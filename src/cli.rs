use crate::bridge_http::connect_or_autostart;
use crate::config::{strip_bom, AppConfig, HumanizeMode, TypingPreset};
use crate::mcp::dispatch_tool_call;
use crate::models::DriveOutputMode;
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

pub fn print_help() {
    println!(
        r#"gemini-web-mcp v{} — Rust + Vector GUI MCP Bridge for Gemini Web

USAGE:
  gemini-web-mcp daemon                   Run headless/hidden background WebView2 daemon (no GUI window)
  gemini-web-mcp [gui] [--hidden]         Open desktop vector Console GUI (reveals running daemon if already up)
  gemini-web-mcp mcp [--no-autostart]     Run MCP JSON-RPC 2.0 server over stdio (auto-starts hidden daemon)
  gemini-web-mcp cli <subcommand> [...]   Local skill invocation CLI

CLI SUBCOMMANDS:
  status [--conversations] [--events N] [--config] [--full]
                                          Show compact daemon, login, slots, probe, and Drive status
  show | hide | shutdown                  Reveal console GUI, hide it back to background, or stop daemon
  preview --prompt "..." [--humanize ...] Dry-run prompt humanizer + typing cadence telemetry
  submit --prompt "..." [options]         Submit one subtask (--prompt-file, --title, --parent, --mode,
                                          --model, --skill NAME (repeatable, invokes @NAME),
                                          --keep-context, --no-auto-delete, --humanize, --typing,
                                          --attach FILE, --attach-dir DIR, --strict-attachments,
                                          --upstream-mode summary|attach_artifact|drive_link,
                                          --image IMG, --drive-file ID|URL, --drive-link URL,
                                          --drive off|auto|force, --drive-folder, --wait, --timeout)
  batch --file <spec.json> [--wait]       Dispatch parallel subtask DAG from JSON file
  list [--parent ID] [--state STATE] [--limit N] [--offset N] [--details]
                                          List newest conversations as compact summaries (default limit 20)
  pack --dir <DIR> [--out FILE] [--max-bytes N]
                                          Bundle repo tree + source files into one attachable Markdown file
  get <conv_id> [--full] [--offset N]     Show conversation details & collected output
  wait [--conv ID | --parent ID]          Wait for terminal completion (--timeout SECS, default 240, cap 300)
  send <conv_id> --prompt "..." [--wait]  Send follow-up (--skill NAME, --model, --attach, --attach-dir, --strict-attachments)
  cancel <conv_id>                        Cancel a queued/running conversation and close its tab
  retry <conv_id> [--reset] [--prompt P] [--wait] [--timeout SECS]
                                          Re-queue a failed/crashed/cancelled conversation
  screenshot [conv_id] [--out FILE]       Capture WebView2 PNG screenshot for visual troubleshooting
  collect <conv_id>                       Force harvest latest output to local artifact
  policy <conv_id> --keep true|false      Agent sets keep_context / auto_delete policy
  delete <conv_id> [--force] [--purge]    Delete remote Gemini chat (artifact backed up first)
  open|focus [conv_id | __login__]        Focus embedded browser tab in Console GUI
  probe [conv_id] [--url URL] [--refresh] [--no-wait] [--timeout SECS]
                                          Run DOM probe (auto-waits/auto-refreshes on cold start)
  skills <list|create|delete> [...]       List, create (?skillEditor or upload), or delete Gemini Web skills
  web-mcp <list|add|remove> [...]         List, add, or remove custom remote HTTPS MCP servers
  drive-list [--folder ID] [--query Q]    Read-only Google Drive listing/search via gdrive CLI
  drive-collect [--file ID|URL] [--tag T] Collect large output from Drive (--format md|txt|csv|pdf)
  config [show | set --json '{{...}}']      Inspect or update runtime configuration
  install-skill [--target DIR]            Copy local skill bundle into Antigravity/user skills dir
"#,
        env!("CARGO_PKG_VERSION")
    );
}

pub fn run_cli(cfg: &AppConfig, args: &[String]) -> Result<()> {
    let sub = args.first().map(String::as_str).unwrap_or("help");
    let raw_rest = if args.len() > 1 { &args[1..] } else { &[] };
    let no_autostart = raw_rest.iter().any(|a| a == "--no-autostart");
    let allow_auto = !no_autostart;
    let filtered: Vec<String> = raw_rest
        .iter()
        .filter(|a| a.as_str() != "--no-autostart")
        .cloned()
        .collect();
    let rest = filtered.as_slice();

    let out: Value = match sub {
        "help" | "-h" | "--help" => {
            print_help();
            return Ok(());
        }
        "status" => {
            let mut body = json!({});
            if has_flag(rest, "--full") {
                body["full"] = json!(true);
            } else {
                if has_flag(rest, "--conversations") {
                    body["include_conversations"] = json!(true);
                }
                if has_flag(rest, "--config") {
                    body["include_config"] = json!(true);
                }
                if let Some(n) = flag_val_u64(rest, "--events")? {
                    body["events_limit"] = json!(n);
                }
            }
            dispatch_tool_call(cfg, false, "gemini_health", &body)?
        }
        "daemon" => {
            let client = connect_or_autostart(cfg, true)?;
            client.get("/api/health")?
        }
        "show" => {
            let client = connect_or_autostart(cfg, allow_auto)?;
            client.post("/api/window", &json!({ "visible": true }))?
        }
        "hide" => {
            let client = connect_or_autostart(cfg, false)?;
            client.post("/api/window", &json!({ "visible": false }))?
        }
        "shutdown" => {
            let client = connect_or_autostart(cfg, false)?;
            client.post("/api/shutdown", &json!({}))?
        }
        "modes" => dispatch_tool_call(cfg, false, "gemini_list_modes", &json!({}))?,
        "preview" => {
            let prompt = read_prompt_arg(rest)?;
            let mut body = json!({ "prompt": prompt });
            if let Some(v) = flag_val(rest, "--humanize") {
                if HumanizeMode::parse(&v).is_none() {
                    anyhow::bail!("invalid --humanize '{v}' (expected none|light|natural)");
                }
                body["humanize_mode"] = json!(v);
            }
            if let Some(v) = flag_val(rest, "--typing") {
                if TypingPreset::parse(&v).is_none() {
                    anyhow::bail!("invalid --typing '{v}' (expected paste|natural|careful|brisk|stealth)");
                }
                body["typing_preset"] = json!(v);
            }
            if let Some(v) = flag_val(rest, "--drive") {
                if DriveOutputMode::parse(&v).is_none() {
                    anyhow::bail!("invalid --drive '{v}' (expected off|auto|force)");
                }
                body["drive_output"] = json!(v);
            }
            dispatch_tool_call(cfg, false, "gemini_preview_humanize", &body)?
        }
        "submit" => {
            let prompt = read_prompt_arg(rest)?;
            let mut body = json!({ "prompt": prompt });
            if let Some(v) = flag_val(rest, "--title") {
                body["title"] = json!(v);
            }
            if let Some(v) = flag_val(rest, "--parent") {
                body["parent_task_id"] = json!(v);
            }
            if let Some(v) = flag_val(rest, "--id") {
                body["subtask_id"] = json!(v);
            }
            if let Some(v) = flag_val(rest, "--mode") {
                body["task_mode"] = json!(v);
            }
            if let Some(v) = flag_val(rest, "--model") {
                body["model"] = json!(v);
            }
            if has_flag(rest, "--keep-context") {
                body["keep_context"] = json!(true);
            }
            if has_flag(rest, "--no-auto-delete") {
                body["auto_delete_on_collect"] = json!(false);
            }
            if let Some(v) = flag_val(rest, "--humanize") {
                body["humanize_mode"] = json!(v);
            }
            if let Some(v) = flag_val(rest, "--typing") {
                body["typing_preset"] = json!(v);
            }
            if let Some(v) = flag_val(rest, "--drive") {
                body["drive_output"] = json!(v);
            }
            if let Some(v) = flag_val(rest, "--drive-folder") {
                body["drive_folder_id"] = json!(v);
            }
            if let Some(v) = flag_val(rest, "--model") {
                body["model"] = json!(v);
            }
            let atts = collect_attachment_flags(rest);
            if !atts.is_empty() {
                body["attachments"] = json!(atts);
            }
            let dirs = collect_multi_flag(rest, "--attach-dir");
            if !dirs.is_empty() {
                body["attach_dirs"] = json!(dirs);
            }
            if has_flag(rest, "--strict-attachments") {
                body["strict_attachments"] = json!(true);
            }
            if has_flag(rest, "--no-strict-attachments") {
                body["strict_attachments"] = json!(false);
            }
            if let Some(v) = flag_val(rest, "--upstream-mode") {
                body["upstream_mode"] = json!(v);
            }
            let skills = collect_multi_flag(rest, "--skill");
            if !skills.is_empty() {
                body["skills"] = json!(skills);
            }
            if has_flag(rest, "--wait") {
                body["wait"] = json!(true);
            }
            if let Some(v) = flag_val_u64(rest, "--timeout")? {
                body["timeout_secs"] = json!(v);
                body["wait_timeout_secs"] = json!(v);
            }
            dispatch_tool_call(cfg, allow_auto, "gemini_submit_subtask", &body)?
        }
        "batch" => {
            let file = flag_val(rest, "--file")
                .ok_or_else(|| anyhow::anyhow!("--file <spec.json> is required"))?;
            let raw = fs::read_to_string(&file).with_context(|| format!("read batch file {file}"))?;
            let parsed: Value = serde_json::from_str(strip_bom(&raw)).context("parse batch JSON")?;
            let mut body = match parsed {
                Value::Object(m) => Value::Object(m),
                Value::Array(arr) => json!({ "subtasks": arr }),
                _ => anyhow::bail!("batch JSON must be an object with 'subtasks' or a JSON array of subtasks"),
            };
            if has_flag(rest, "--wait") {
                body["wait_all"] = json!(true);
            }
            if let Some(p) = flag_val(rest, "--parent") {
                body["parent_task_id"] = json!(p);
            }
            if let Some(t) = flag_val_u64(rest, "--timeout")? {
                body["wait_timeout_secs"] = json!(t);
            }
            dispatch_tool_call(cfg, allow_auto, "gemini_batch_dispatch", &body)?
        }
        "list" => {
            let mut body = json!({});
            if let Some(v) = flag_val(rest, "--parent") {
                body["parent_task_id"] = json!(v);
            }
            if let Some(v) = flag_val(rest, "--state") {
                body["state"] = json!(v);
            }
            if let Some(n) = flag_val_u64(rest, "--limit")? {
                body["limit"] = json!(n);
            }
            if let Some(o) = flag_val_u64(rest, "--offset")? {
                body["offset"] = json!(o);
            }
            if has_flag(rest, "--details") {
                body["include_details"] = json!(true);
            }
            dispatch_tool_call(cfg, allow_auto, "gemini_list_conversations", &body)?
        }
        "pack" => {
            let dir = flag_val(rest, "--dir")
                .ok_or_else(|| anyhow::anyhow!("--dir <DIR> is required"))?;
            let out_path = flag_val(rest, "--out")
                .map(PathBuf::from)
                .unwrap_or_else(|| cfg.data_dir.join("artifacts").join("packed_context.md"));
            let max_bytes = flag_val_u64(rest, "--max-bytes")?.unwrap_or(256 * 1024) as usize;
            let (file_count, bytes, truncated) =
                crate::drive::pack_dir_to_markdown(Path::new(&dir), &out_path, max_bytes)?;
            json!({
                "ok": true,
                "dir": dir,
                "out_path": out_path,
                "files_packed": file_count,
                "bytes": bytes,
                "truncated": truncated
            })
        }
        "get" => {
            let cid = rest
                .first()
                .ok_or_else(|| anyhow::anyhow!("conv_id is required"))?;
            let mut body = json!({
                "conv_id": cid,
                "include_full_output": has_flag(rest, "--full")
            });
            if let Some(v) = flag_val_u64(rest, "--offset")? {
                body["offset"] = json!(v);
            }
            if let Some(v) = flag_val_u64(rest, "--limit")? {
                body["limit"] = json!(v);
            }
            dispatch_tool_call(cfg, allow_auto, "gemini_get_conversation", &body)?
        }
        "wait" => {
            let mut body = json!({});
            if let Some(v) = flag_val(rest, "--conv") {
                body["conv_id"] = json!(v);
            }
            if let Some(v) = flag_val(rest, "--parent") {
                body["parent_task_id"] = json!(v);
            }
            if let Some(v) = flag_val_u64(rest, "--timeout")? {
                body["timeout_secs"] = json!(v);
            }
            dispatch_tool_call(cfg, allow_auto, "gemini_wait_for_conversation", &body)?
        }
        "send" => {
            let cid = rest
                .first()
                .ok_or_else(|| anyhow::anyhow!("conv_id is required"))?;
            let prompt = read_prompt_arg(&rest[1..])?;
            let mut body = json!({ "conv_id": cid, "prompt": prompt });
            if has_flag(rest, "--wait") {
                body["wait"] = json!(true);
            }
            if let Some(v) = flag_val(rest, "--keep-context") {
                body["keep_context"] = json!(parse_cli_bool(&v, "--keep-context")?);
            }
            if let Some(v) = flag_val(rest, "--humanize") {
                if HumanizeMode::parse(&v).is_none() {
                    anyhow::bail!("invalid --humanize '{v}'");
                }
                body["humanize_mode"] = json!(v);
            }
            if let Some(v) = flag_val(rest, "--drive") {
                if DriveOutputMode::parse(&v).is_none() {
                    anyhow::bail!("invalid --drive '{v}'");
                }
                body["drive_output"] = json!(v);
            }
            if let Some(v) = flag_val(rest, "--drive-folder") {
                body["drive_folder_id"] = json!(v);
            }
            if let Some(v) = flag_val(rest, "--model") {
                body["model"] = json!(v);
            }
            let atts = collect_attachment_flags(&rest[1..]);
            if !atts.is_empty() {
                body["attachments"] = json!(atts);
            }
            let dirs = collect_multi_flag(&rest[1..], "--attach-dir");
            if !dirs.is_empty() {
                body["attach_dirs"] = json!(dirs);
            }
            if has_flag(&rest[1..], "--strict-attachments") {
                body["strict_attachments"] = json!(true);
            }
            if has_flag(&rest[1..], "--no-strict-attachments") {
                body["strict_attachments"] = json!(false);
            }
            let skills = collect_multi_flag(&rest[1..], "--skill");
            if !skills.is_empty() {
                body["skills"] = json!(skills);
            }
            if let Some(v) = flag_val_u64(rest, "--timeout")? {
                body["wait_timeout_secs"] = json!(v);
            }
            dispatch_tool_call(cfg, allow_auto, "gemini_send_followup", &body)?
        }
        "cancel" => {
            let cid = rest
                .first()
                .ok_or_else(|| anyhow::anyhow!("conv_id is required"))?;
            dispatch_tool_call(cfg, allow_auto, "gemini_cancel_conversation", &json!({ "conv_id": cid }))?
        }
        "retry" => {
            let cid = rest
                .first()
                .ok_or_else(|| anyhow::anyhow!("conv_id is required"))?;
            let mut body = json!({
                "conv_id": cid,
                "reset_remote": has_flag(rest, "--reset-remote"),
                "wait": has_flag(rest, "--wait")
            });
            if let Some(p) = flag_val(rest, "--prompt") {
                body["prompt"] = json!(p);
            }
            if let Some(t) = flag_val_u64(rest, "--timeout")? {
                body["wait_timeout_secs"] = json!(t);
            }
            dispatch_tool_call(cfg, allow_auto, "gemini_retry_conversation", &body)?
        }
        "screenshot" => {
            let mut body = json!({ "save_to_disk": true });
            if let Some(cid) = rest.first().filter(|s| !s.starts_with("--")) {
                body["conv_id"] = json!(cid);
            }
            let mut resp = dispatch_tool_call(cfg, allow_auto, "gemini_screenshot", &body)?;
            if let Some(out_file) = flag_val(rest, "--out") {
                if let Some(b64) = resp
                    .get("data")
                    .and_then(|d| d.get("base64"))
                    .and_then(|v| v.as_str())
                {
                    let bytes = crate::drive::decode_base64(b64)?;
                    if let Some(parent) = Path::new(&out_file).parent() {
                        if !parent.as_os_str().is_empty() {
                            fs::create_dir_all(parent)?;
                        }
                    }
                    fs::write(&out_file, bytes)?;
                    if let Some(obj) = resp.get_mut("data").and_then(|d| d.as_object_mut()) {
                        obj.insert("saved_out".into(), json!(out_file));
                    }
                }
            }
            if !has_flag(rest, "--include-base64") {
                if let Some(obj) = resp.get_mut("data").and_then(|d| d.as_object_mut()) {
                    obj.remove("base64");
                }
            }
            resp
        }
        "collect" => {
            let cid = rest
                .first()
                .ok_or_else(|| anyhow::anyhow!("conv_id is required"))?;
            dispatch_tool_call(cfg, allow_auto, "gemini_collect_result", &json!({ "conv_id": cid }))?
        }
        "policy" => {
            let cid = rest
                .first()
                .ok_or_else(|| anyhow::anyhow!("conv_id is required"))?;
            let keep_s = flag_val(rest, "--keep")
                .ok_or_else(|| anyhow::anyhow!("--keep true|false is required"))?;
            let keep = parse_cli_bool(&keep_s, "--keep")?;
            let mut body = json!({ "conv_id": cid, "keep_context": keep });
            if let Some(ad) = flag_val(rest, "--auto-delete") {
                body["auto_delete_on_collect"] = json!(parse_cli_bool(&ad, "--auto-delete")?);
            }
            dispatch_tool_call(cfg, allow_auto, "gemini_set_context_policy", &body)?
        }
        "delete" => {
            let cid = rest
                .first()
                .ok_or_else(|| anyhow::anyhow!("conv_id is required"))?;
            dispatch_tool_call(
                cfg,
                allow_auto,
                "gemini_delete_conversation",
                &json!({
                    "conv_id": cid,
                    "force": has_flag(rest, "--force"),
                    "purge_local_record": has_flag(rest, "--purge")
                }),
            )?
        }
        "open" | "focus" => {
            let cid = rest.first().map(String::as_str).unwrap_or("__login__");
            dispatch_tool_call(cfg, allow_auto, "gemini_focus_conversation", &json!({ "conv_id": cid }))?
        }
        "probe" => {
            let mut body = json!({
                "wait_ready": !has_flag(rest, "--no-wait"),
                "refresh": has_flag(rest, "--refresh")
            });
            if let Some(t) = flag_val_u64(rest, "--timeout")? {
                body["wait_timeout_secs"] = json!(t);
            }
            if let Some(u) = flag_val(rest, "--url") {
                body["url"] = json!(u);
            } else if let Some(cid) = rest.first().filter(|s| !s.starts_with("--")) {
                body["conv_id"] = json!(cid);
            }
            dispatch_tool_call(cfg, allow_auto, "gemini_probe_dom", &body)?
        }
        "skills" => {
            let action = rest.first().map(String::as_str).unwrap_or("list");
            let srest = if rest.len() > 1 { &rest[1..] } else { &[] };
            match action {
                "list" => {
                    let mut body = json!({ "installed_only": has_flag(srest, "--installed") });
                    if let Some(q) = flag_val(srest, "--query") {
                        body["query"] = json!(q);
                    }
                    dispatch_tool_call(cfg, allow_auto, "gemini_list_skills", &body)?
                }
                "create" => {
                    let name = flag_val(srest, "--name")
                        .ok_or_else(|| anyhow::anyhow!("--name <SKILL_NAME> is required"))?;
                    let mut body = json!({ "name": name, "save": !has_flag(srest, "--no-save") });
                    if let Some(d) = flag_val(srest, "--description") {
                        body["description"] = json!(d);
                    }
                    if let Some(i) = flag_val(srest, "--instructions") {
                        body["instructions"] = json!(i);
                    } else if let Some(f) = flag_val(srest, "--instructions-file") {
                        let s = fs::read_to_string(&f)
                            .with_context(|| format!("read instructions file {f}"))?;
                        body["instructions"] = json!(strip_bom(&s));
                    }
                    if let Some(u) = flag_val(srest, "--upload") {
                        body["upload_path"] = json!(u);
                    }
                    if let Some(eu) = flag_val(srest, "--editor-url") {
                        body["editor_url"] = json!(eu);
                    }
                    dispatch_tool_call(cfg, allow_auto, "gemini_create_skill", &body)?
                }
                "delete" => {
                    let name = flag_val(srest, "--name")
                        .or_else(|| srest.first().filter(|s| !s.starts_with("--")).cloned())
                        .ok_or_else(|| anyhow::anyhow!("skill name is required"))?;
                    dispatch_tool_call(cfg, allow_auto, "gemini_delete_skill", &json!({ "name": name }))?
                }
                other => anyhow::bail!("unknown skills subcommand '{other}' (expected list|create|delete)"),
            }
        }
        "web-mcp" => {
            let action = rest.first().map(String::as_str).unwrap_or("list");
            let wrest = if rest.len() > 1 { &rest[1..] } else { &[] };
            match action {
                "list" => {
                    let mut body = json!({});
                    if let Some(u) = flag_val(wrest, "--apps-url") {
                        body["apps_url"] = json!(u);
                    }
                    dispatch_tool_call(cfg, allow_auto, "gemini_list_web_mcps", &body)?
                }
                "add" => {
                    let server_url = flag_val(wrest, "--url")
                        .ok_or_else(|| anyhow::anyhow!("--url <HTTPS_MCP_URL> is required"))?;
                    let mut body = json!({
                        "server_url": server_url,
                        "open_for_oauth": !has_flag(wrest, "--no-open-oauth")
                    });
                    if let Some(n) = flag_val(wrest, "--name") {
                        body["name"] = json!(n);
                    }
                    if let Some(d) = flag_val(wrest, "--description") {
                        body["description"] = json!(d);
                    }
                    if let Some(a) = flag_val(wrest, "--auth-type") {
                        body["auth_type"] = json!(a);
                    }
                    if let Some(c) = flag_val(wrest, "--client-id") {
                        body["client_id"] = json!(c);
                    }
                    if let Some(cs) = flag_val(wrest, "--client-secret") {
                        body["client_secret"] = json!(cs);
                    }
                    if let Some(bt) = flag_val(wrest, "--bearer-token") {
                        body["bearer_token"] = json!(bt);
                    }
                    if let Some(au) = flag_val(wrest, "--apps-url") {
                        body["apps_url"] = json!(au);
                    }
                    dispatch_tool_call(cfg, allow_auto, "gemini_add_web_mcp", &body)?
                }
                "remove" => {
                    let name = flag_val(wrest, "--name")
                        .or_else(|| wrest.first().filter(|s| !s.starts_with("--")).cloned())
                        .ok_or_else(|| anyhow::anyhow!("app name is required"))?;
                    let mut body = json!({ "name": name });
                    if let Some(au) = flag_val(wrest, "--apps-url") {
                        body["apps_url"] = json!(au);
                    }
                    dispatch_tool_call(cfg, allow_auto, "gemini_remove_web_mcp", &body)?
                }
                other => anyhow::bail!("unknown web-mcp subcommand '{other}' (expected list|add|remove)"),
            }
        }
        "drive-list" => {
            let mut body = json!({});
            if let Some(v) = flag_val(rest, "--folder") {
                body["folder_id"] = json!(v);
            }
            if let Some(v) = flag_val(rest, "--query") {
                body["query"] = json!(v);
            }
            if let Some(v) = flag_val_u64(rest, "--max")? {
                body["max"] = json!(v);
            }
            dispatch_tool_call(cfg, allow_auto, "gemini_drive_list", &body)?
        }
        "drive-collect" => {
            let mut body = json!({});
            if let Some(v) = flag_val(rest, "--file") {
                body["file_id"] = json!(v);
            }
            if let Some(v) = flag_val(rest, "--tag") {
                body["artifact_tag"] = json!(v);
            }
            if let Some(v) = flag_val(rest, "--folder") {
                body["folder_id"] = json!(v);
            }
            if let Some(v) = flag_val(rest, "--format") {
                body["export_format"] = json!(v);
            }
            if let Some(v) = flag_val(rest, "--conv") {
                body["conv_id"] = json!(v);
            }
            dispatch_tool_call(cfg, allow_auto, "gemini_drive_collect", &body)?
        }
        "config" => {
            let action = rest.first().map(String::as_str).unwrap_or("show");
            if action == "set" {
                let raw = flag_val(&rest[1..], "--json")
                    .ok_or_else(|| anyhow::anyhow!("--json '{{...}}' is required"))?;
                let patch: Value = serde_json::from_str(&raw).context("parse config patch JSON")?;
                // Update running daemon if available; otherwise persist directly.
                if let Ok(client) = connect_or_autostart(cfg, false) {
                    client.post("/api/config", &patch)?
                } else {
                    let mut c = cfg.clone();
                    c.apply_patch(&patch)?;
                    c.save()?;
                    json!({ "ok": true, "data": c })
                }
            } else {
                json!({ "ok": true, "data": cfg })
            }
        }
        "install-skill" => {
            let target_dir = flag_val(rest, "--target")
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    dirs::home_dir()
                        .unwrap_or_else(|| PathBuf::from("."))
                        .join(".gemini")
                        .join("config")
                        .join("skills")
                        .join("gemini-web-worker")
                });
            let src_dir = find_skill_source_dir()?;
            copy_dir_recursive(&src_dir, &target_dir)?;
            let exe_path = std::env::current_exe().context("resolve current executable path")?;
            fs::write(target_dir.join("bin-path.txt"), exe_path.to_string_lossy().as_bytes())
                .context("write bin-path.txt for installed skill")?;
            json!({
                "ok": true,
                "source": src_dir,
                "installed_to": target_dir,
                "binary_path": exe_path
            })
        }
        other => anyhow::bail!("unknown cli subcommand '{other}'. Run `gemini-web-mcp cli help`."),
    };

    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(())
}

fn has_flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn collect_multi_flag(args: &[String], name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    let prefix = format!("{name}=");
    while i < args.len() {
        if args[i] == name && i + 1 < args.len() {
            out.push(args[i + 1].clone());
            i += 2;
            continue;
        }
        if let Some(rest) = args[i].strip_prefix(&prefix) {
            out.push(rest.to_string());
        }
        i += 1;
    }
    out
}

fn collect_attachment_flags(args: &[String]) -> Vec<Value> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if i + 1 < args.len() {
            match args[i].as_str() {
                "--attach" | "--file" => {
                    out.push(json!({ "kind": "file", "path": args[i + 1] }));
                    i += 2;
                    continue;
                }
                "--image" => {
                    out.push(json!({ "kind": "image", "path": args[i + 1] }));
                    i += 2;
                    continue;
                }
                "--drive-file" => {
                    out.push(json!({ "kind": "drive", "drive_url": args[i + 1] }));
                    i += 2;
                    continue;
                }
                "--drive-link" => {
                    out.push(json!({ "kind": "drive_link", "drive_url": args[i + 1] }));
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }
        i += 1;
    }
    out
}

fn flag_val(args: &[String], name: &str) -> Option<String> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == name && i + 1 < args.len() {
            return Some(args[i + 1].clone());
        }
        if let Some(rest) = args[i].strip_prefix(&format!("{name}=")) {
            return Some(rest.to_string());
        }
        i += 1;
    }
    None
}

fn parse_cli_bool(raw: &str, flag: &str) -> Result<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Ok(true),
        "false" | "0" | "no" => Ok(false),
        other => anyhow::bail!("invalid boolean for {flag}: '{other}' (expected true|false)"),
    }
}

fn flag_val_u64(args: &[String], name: &str) -> Result<Option<u64>> {
    match flag_val(args, name) {
        Some(s) => s
            .parse::<u64>()
            .map(Some)
            .with_context(|| format!("invalid integer for {name}: '{s}'")),
        None => Ok(None),
    }
}

fn read_prompt_arg(args: &[String]) -> Result<String> {
    if let Some(p) = flag_val(args, "--prompt") {
        return Ok(p);
    }
    if let Some(f) = flag_val(args, "--prompt-file") {
        let s = fs::read_to_string(&f).with_context(|| format!("read prompt file {f}"))?;
        return Ok(strip_bom(&s).to_string());
    }
    anyhow::bail!("provide --prompt \"...\" or --prompt-file <path>")
}

fn find_skill_source_dir() -> Result<PathBuf> {
    let candidates = [
        PathBuf::from("skills").join("gemini-web-worker"),
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("skills").join("gemini-web-worker")))
            .unwrap_or_default(),
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().and_then(|d| d.parent()).and_then(|d| d.parent()).map(|d| d.join("skills").join("gemini-web-worker")))
            .unwrap_or_default(),
    ];
    for c in candidates {
        if c.join("SKILL.md").exists() {
            return Ok(c);
        }
    }
    anyhow::bail!("could not locate skills/gemini-web-worker/SKILL.md")
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let dst_path = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &dst_path)?;
        } else {
            fs::copy(entry.path(), dst_path)?;
        }
    }
    Ok(())
}

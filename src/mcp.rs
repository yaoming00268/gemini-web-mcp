use crate::bridge_http::{connect_or_autostart, urlencoding_encode, BridgeClient};
use crate::config::{AppConfig, HumanizeMode, TypingPreset};
use crate::drive::{ensure_artifact_subdir, DriveCollector};
use crate::humanizer::humanize_prompt;
use crate::models::DriveOutputMode;
use crate::typing::build_typing_plan;
use anyhow::Result;
use serde_json::{json, Value};
use std::io::{BufRead, Write};

const PROTOCOL_VERSION: &str = "2025-03-26";

pub fn tool_definitions() -> Value {
    let mut tools = Vec::new();
    tools.push(json!({
        "name": "gemini_health",
        "description": "Check Gemini Web MCP daemon status, embedded WebView2 login state, concurrency slot usage, conversation counts, fallback signal (challenge/login/rate-limit), latest DOM probe, and Google Drive availability. Auto-starts the hidden background daemon by default when called via MCP (pass autostart=false for a passive check). Returns a compact summary by default; pass include_conversations, events_limit, include_config, or full=true for expanded details.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "autostart": { "type": "boolean", "default": true, "description": "Automatically launch the hidden background daemon if it is not running (ignored when --no-autostart is set)." },
                "include_conversations": { "type": "boolean", "default": false, "description": "Include compact ConversationSummary entries." },
                "events_limit": { "type": "integer", "minimum": 0, "maximum": 400, "default": 0, "description": "Include the most recent N event entries (0 omits events)." },
                "include_config": { "type": "boolean", "default": false, "description": "Include runtime AppConfig in the response." },
                "full": { "type": "boolean", "default": false, "description": "Return the full legacy DashboardSnapshot including all conversation turns and telemetry." }
            },
            "additionalProperties": false
        }
    }));
    tools.push(json!({
        "name": "gemini_list_modes",
        "description": "List supported Gemini Web task/tool modes, humanization levels, and typing cadence presets.",
        "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
    }));
    tools.push(json!({
        "name": "gemini_preview_humanize",
        "description": "Dry-run preview of prompt humanization, optional Google Drive export instruction, and human-like typing schedule telemetry (no browser interaction).",
        "inputSchema": {
            "type": "object",
            "properties": {
                "prompt": { "type": "string", "description": "Subtask prompt drafted by the agent." },
                "humanize_mode": { "type": "string", "enum": ["none", "light", "natural"] },
                "typing_preset": { "type": "string", "enum": ["paste", "natural", "careful", "brisk", "stealth"] },
                "drive_output": { "type": "string", "enum": ["off", "auto", "force"] },
                "subtask_id": { "type": "string" },
                "drive_folder_id": { "type": "string" },
                "expected_output_format": { "type": "string" }
            },
            "required": ["prompt"]
        }
    }));
    tools.push(json!({
        "name": "gemini_submit_subtask",
        "description": "Dispatch one agent-authored subtask to a new parallel Gemini Web conversation. Defaults to fast clipboard paste ('paste') with a short review pause (optional char-by-char presets: natural/careful/brisk/stealth). Prefer drive_output='force' or 'auto' for code/project deliverables so Task mode writes complete files to Google Drive and replies only with Drive links + a short summary. Always pass attachments for code/repo tasks. Returns a compact ConversationSummary by default (pass include_details=true for full record).",
        "inputSchema": {
            "type": "object",
            "properties": {
                "prompt": { "type": "string" },
                "title": { "type": "string" },
                "parent_task_id": { "type": "string" },
                "subtask_id": { "type": "string" },
                "task_mode": { "type": "string", "description": "default | fast | flash | thinking | pro | task | agent | deep_research | canvas (task = composer 对话/任务 toggle, distinct from sidebar agent)" },
                "model": { "type": "string", "description": "Gemini Web high-tier model selector (default config is auto_high): auto_high | highest | neon (Neon High/氖 高, frontend/UI/CSS/SVG) | helium (Helium High/氦 高, backend/Rust/systems/algorithms) | neon_xhigh | helium_xhigh | hydrogen | carbon | pro | flash | thinking | auto (keep current) | or exact UI label." },
                "skills": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional Gemini Web skill names to invoke via @skill_name before pasting the prompt (e.g. [\"clean-coder\", \"技巧\"])."
                },
                "keep_context": { "type": "boolean", "description": "Agent decides whether to keep remote chat context for follow-ups." },
                "auto_delete_on_collect": { "type": "boolean" },
                "humanize_mode": { "type": "string", "enum": ["none", "light", "natural"] },
                "typing_preset": { "type": "string", "enum": ["paste", "natural", "careful", "brisk", "stealth"] },
                "drive_output": { "type": "string", "enum": ["off", "auto", "force"] },
                "drive_folder_id": { "type": "string" },
                "expected_output_format": { "type": "string" },
                "include_details": { "type": "boolean", "default": false },
                "attachments": {
                    "type": "array",
                    "description": "Files, images, or Google Drive files to paste/attach into the Gemini Web composer.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "kind": { "type": "string", "enum": ["auto", "file", "image", "drive", "drive_link"] },
                            "path": { "type": "string", "description": "Local file or image path pasted via ClipboardEvent('paste')." },
                            "drive_url": { "type": "string", "description": "Google Drive/Docs URL or file ID (fetched via WebView2 and pasted, or linked)." },
                            "filename": { "type": "string" },
                            "mime_type": { "type": "string" }
                        }
                    }
                },
                "timeout_secs": { "type": "integer", "minimum": 15 },
                "wait": { "type": "boolean", "default": false },
                "wait_timeout_secs": { "type": "integer", "minimum": 1 }
            },
            "required": ["prompt"]
        }
    }));
    tools.push(json!({
        "name": "gemini_batch_dispatch",
        "description": "Dispatch multiple agent-split subtasks in parallel with optional depends_on DAG ordering and upstream output injection.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "parent_task_id": { "type": "string" },
                "wait_all": { "type": "boolean", "default": false },
                "wait_timeout_secs": { "type": "integer", "minimum": 1 },
                "include_details": { "type": "boolean", "default": false },
                "subtasks": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "subtask_id": { "type": "string" },
                            "title": { "type": "string" },
                            "prompt": { "type": "string" },
                            "task_mode": { "type": "string" },
                            "model": { "type": "string", "description": "auto_high | highest | neon (Neon High/UI) | helium (Helium High/backend) | pro | flash | thinking | auto | custom label" },
                            "skills": { "type": "array", "items": { "type": "string" }, "description": "Optional Gemini Web skill names invoked via @skill_name." },
                            "keep_context": { "type": "boolean" },
                            "auto_delete_on_collect": { "type": "boolean" },
                            "humanize_mode": { "type": "string", "enum": ["none", "light", "natural"] },
                            "typing_preset": { "type": "string", "enum": ["paste", "natural", "careful", "brisk", "stealth"] },
                            "drive_output": { "type": "string", "enum": ["off", "auto", "force"] },
                            "drive_folder_id": { "type": "string" },
                            "attachments": {
                                "type": "array",
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "kind": { "type": "string", "enum": ["auto", "file", "image", "drive", "drive_link"] },
                                        "path": { "type": "string" },
                                        "drive_url": { "type": "string" },
                                        "filename": { "type": "string" },
                                        "mime_type": { "type": "string" }
                                    }
                                }
                            },
                            "depends_on": { "type": "array", "items": { "type": "string" } },
                            "inject_upstream_outputs": { "type": "boolean" },
                            "priority": { "type": "integer" },
                            "timeout_secs": { "type": "integer" }
                        },
                        "required": ["prompt"]
                    }
                }
            },
            "required": ["subtasks"]
        }
    }));
    tools.push(json!({
        "name": "gemini_list_conversations",
        "description": "List tracked Gemini Web conversations (newest-updated first) as compact summaries (live URLs, status, keep_context policy, deletion state, turn count, response size, Drive refs, and artifact paths). Defaults to limit=20; pass limit/offset or include_details=true as needed.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "parent_task_id": { "type": "string" },
                "state": { "type": "string" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 20 },
                "offset": { "type": "integer", "minimum": 0, "default": 0 },
                "include_details": { "type": "boolean", "default": false, "description": "Return full ConversationRecord entries including prompts, turns, and typing telemetry." }
            }
        }
    }));
    tools.push(json!({
        "name": "gemini_get_conversation",
        "description": "Fetch details, exact Gemini URL, collected output (supports paging for large responses), typing telemetry, and Drive artifact metadata for one conversation.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "conv_id": { "type": "string" },
                "include_full_output": { "type": "boolean", "default": false },
                "offset": { "type": "integer", "minimum": 0 },
                "limit": { "type": "integer", "minimum": 1 }
            },
            "required": ["conv_id"]
        }
    }));
    tools.push(json!({
        "name": "gemini_wait_for_conversation",
        "description": "Wait for a conversation (conv_id) or batch (parent_task_id) to reach a terminal state. Returns IMMEDIATELY the instant a task completes (zero wasted tail wait). Coding/analysis Task runs commonly take 3–5 minutes, so default timeout_secs is 240 (server cap configurable up to 600, default 300) — avoid wasteful 55s micro-polls. Emits MCP notifications/progress when progressToken is provided. When next_action='poll_wait' and fallback.fallback_recommended=false, keep waiting instead of rewriting locally.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "conv_id": { "type": "string" },
                "parent_task_id": { "type": "string" },
                "timeout_secs": { "type": "integer", "minimum": 1, "maximum": 600, "default": 240 },
                "include_details": { "type": "boolean", "default": false }
            }
        }
    }));
    tools.push(json!({
        "name": "gemini_send_followup",
        "description": "Continue working inside an existing kept Gemini Web conversation, reusing its context. Returns a compact ConversationSummary by default (pass include_details=true for full record).",
        "inputSchema": {
            "type": "object",
            "properties": {
                "conv_id": { "type": "string" },
                "prompt": { "type": "string" },
                "humanize_mode": { "type": "string", "enum": ["none", "light", "natural"] },
                "keep_context": { "type": "boolean" },
                "drive_output": { "type": "string", "enum": ["off", "auto", "force"] },
                "drive_folder_id": { "type": "string" },
                "model": { "type": "string", "description": "Optional model override for this follow-up (e.g. auto_high, highest, neon, helium)." },
                "skills": { "type": "array", "items": { "type": "string" }, "description": "Optional Gemini Web skill names invoked via @skill_name." },
                "include_details": { "type": "boolean", "default": false },
                "attachments": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "kind": { "type": "string", "enum": ["auto", "file", "image", "drive", "drive_link"] },
                            "path": { "type": "string" },
                            "drive_url": { "type": "string" },
                            "filename": { "type": "string" },
                            "mime_type": { "type": "string" }
                        }
                    }
                },
                "wait": { "type": "boolean", "default": false },
                "wait_timeout_secs": { "type": "integer", "minimum": 1 }
            },
            "required": ["conv_id", "prompt"]
        }
    }));
    tools.push(json!({
        "name": "gemini_collect_result",
        "description": "Force harvest/re-harvest the latest response from an open Gemini Web conversation into durable local artifact storage.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "conv_id": { "type": "string" },
                "include_details": { "type": "boolean", "default": false }
            },
            "required": ["conv_id"]
        }
    }));
    tools.push(json!({
        "name": "gemini_set_context_policy",
        "description": "Explicitly decide whether to keep a conversation's context or allow remote deletion after collection. Returns a compact ConversationSummary by default.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "conv_id": { "type": "string" },
                "keep_context": { "type": "boolean" },
                "auto_delete_on_collect": { "type": "boolean" },
                "include_details": { "type": "boolean", "default": false }
            },
            "required": ["conv_id", "keep_context"]
        }
    }));
    tools.push(json!({
        "name": "gemini_delete_conversation",
        "description": "Delete a conversation on Gemini Web (backs up any un-saved output locally first unless force=true) and free its embedded browser tab slot. Returns a compact ConversationSummary by default.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "conv_id": { "type": "string" },
                "force": { "type": "boolean", "default": false },
                "purge_local_record": { "type": "boolean", "default": false },
                "include_details": { "type": "boolean", "default": false }
            },
            "required": ["conv_id"]
        }
    }));
    tools.push(json!({
        "name": "gemini_focus_conversation",
        "description": "Bring the embedded browser viewport to a specific conversation URL (or '__login__' for manual Google sign-in / CAPTCHA handling).",
        "inputSchema": {
            "type": "object",
            "properties": { "conv_id": { "type": "string", "default": "__login__" } }
        }
    }));
    tools.push(json!({
        "name": "gemini_probe_dom",
        "description": "Inspect the active or specified Gemini Web tab (or any transient https://gemini.google.com/* url like /usage or /customize/skills?skillEditor). Automatically waits for SPA hydration (default up to 12s) and auto-refreshes once if blank. IMPORTANT: If logged_in=false while login_wall=false (e.g. 'Prompt input not found yet'), the page is still loading — NOT signed out. Retry with refresh=true instead of concluding Gemini Web is unavailable.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "conv_id": { "type": "string" },
                "url": { "type": "string", "description": "Optional https://gemini.google.com/* URL to probe in a transient tab." },
                "wait_ready": { "type": "boolean", "default": true, "description": "Wait for SPA hydration until signed-in marker or wall appears." },
                "refresh": { "type": "boolean", "default": false, "description": "Force-reload the tab before probing." },
                "wait_timeout_secs": { "type": "integer", "minimum": 1, "maximum": 30, "default": 12 }
            }
        }
    }));
    tools.push(json!({
        "name": "gemini_list_skills",
        "description": "List Gemini Web Skills from https://gemini.google.com/customize/skills (installed and available sections).",
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "Optional case-insensitive filter against skill name/description." },
                "installed_only": { "type": "boolean", "default": false }
            }
        }
    }));
    tools.push(json!({
        "name": "gemini_create_skill",
        "description": "Create a Gemini Web Skill via https://gemini.google.com/customize/skills?skillEditor (manual editor or file upload). Defaults to save=true and verifies presence in the skill list; pass save=false to leave the pre-filled editor open for manual review.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "name": { "type": "string" },
                "description": { "type": "string" },
                "instructions": { "type": "string" },
                "upload_path": { "type": "string", "description": "Optional local SKILL.md or archive path for the Upload flow." },
                "editor_url": { "type": "string", "description": "Optional https://gemini.google.com/* editor URL override." },
                "save": { "type": "boolean", "default": true }
            },
            "required": ["name"]
        }
    }));
    tools.push(json!({
        "name": "gemini_delete_skill",
        "description": "Delete a Gemini Web Skill by exact name from https://gemini.google.com/customize/skills.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "name": { "type": "string" }
            },
            "required": ["name"]
        }
    }));
    tools.push(json!({
        "name": "gemini_list_web_mcps",
        "description": "List Gemini Web Connected Apps / custom remote MCP servers from Customize -> Connected Apps (关联应用).",
        "inputSchema": {
            "type": "object",
            "properties": {
                "apps_url": { "type": "string", "description": "Optional https://gemini.google.com/* Connected Apps URL override." }
            }
        }
    }));
    tools.push(json!({
        "name": "gemini_add_web_mcp",
        "description": "Add a custom remote HTTPS MCP server in Gemini Web Customize -> Connected Apps (关联应用). Secrets (client_secret, bearer_token) are never logged or returned. Opens the browser tab for user OAuth/consent approval when required.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "server_url": { "type": "string", "description": "Public HTTPS MCP server endpoint URL (Streamable HTTP)." },
                "name": { "type": "string" },
                "description": { "type": "string" },
                "auth_type": { "type": "string", "enum": ["none", "oauth", "bearer"] },
                "client_id": { "type": "string" },
                "client_secret": { "type": "string" },
                "bearer_token": { "type": "string" },
                "apps_url": { "type": "string" },
                "open_for_oauth": { "type": "boolean", "default": true }
            },
            "required": ["server_url"]
        }
    }));
    tools.push(json!({
        "name": "gemini_remove_web_mcp",
        "description": "Remove or disconnect a custom MCP app by name from Gemini Web Customize -> Connected Apps.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "name": { "type": "string" },
                "apps_url": { "type": "string" }
            },
            "required": ["name"]
        }
    }));
    tools.push(json!({
        "name": "gemini_drive_list",
        "description": "Read-only search or listing of Google Drive output files using the local gdrive CLI.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "folder_id": { "type": "string" },
                "query": { "type": "string" },
                "max": { "type": "integer", "minimum": 1, "maximum": 200, "default": 25 }
            }
        }
    }));
    tools.push(json!({
        "name": "gemini_drive_collect",
        "description": "Collect a large subtask artifact from Google Drive via gdrive CLI (by file_id, drive_url, or artifact_tag) and export/download it locally.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "file_id": { "type": "string" },
                "drive_url": { "type": "string" },
                "artifact_tag": { "type": "string" },
                "query": { "type": "string" },
                "folder_id": { "type": "string" },
                "export_format": { "type": "string", "description": "md | txt | html | csv | tsv | pdf | docx" },
                "preview_chars": { "type": "integer", "minimum": 0, "maximum": 12000, "default": 1200 },
                "conv_id": { "type": "string" }
            }
        }
    }));
    tools.push(json!({
        "name": "gemini_update_config",
        "description": "Update runtime configuration (max_concurrency 1..12, default_model, default_wait_timeout_secs, max_sync_wait_secs, default_timeout_secs, default_task_mode, default_humanize_mode, typing_preset, base_cpm, typo_prob, drive settings, selector overrides).",
        "inputSchema": { "type": "object", "additionalProperties": true }
    }));
    Value::Array(tools)
}

/// Run MCP JSON-RPC 2.0 server over stdin/stdout (newline-delimited messages).
pub fn run_stdio_server(cfg: AppConfig, allow_autostart: bool) -> Result<()> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());

    for line_res in stdin.lock().lines() {
        let line = match line_res {
            Ok(l) => l,
            Err(_) => break,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                });
                writeln!(out, "{err_resp}")?;
                out.flush()?;
                continue;
            }
        };

        let id = req.get("id").cloned();
        let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

        // Notifications have no `id` and expect no reply.
        if id.is_none() {
            continue;
        }
        let id = id.unwrap();

        let response = match method {
            "initialize" => {
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": PROTOCOL_VERSION,
                        "capabilities": { "tools": { "listChanged": false } },
                        "serverInfo": {
                            "name": "gemini-web-mcp",
                            "version": env!("CARGO_PKG_VERSION")
                        },
                        "instructions": "Abundant-quota high-tier delegation strategy: (1) Gemini Web quota is abundant and output tokens cost far more locally, so aggressively delegate substantial code, UI, refactoring, analysis, and doc subtasks to Gemini Web Task mode (task_mode='task', drive_output='force' or 'auto', with source attachments). (2) Default to higher-tier models: default_model='auto_high' picks neon (Neon High/氖 高) for frontend/UI/CSS/SVG, helium (Helium High/氦 高) for backend/Rust/systems/algorithms, and highest (Ultra/Pro High/氦 高/氖 高) for general tasks. Default concurrency is 6 (max 12). (3) Wait generously and avoid short micro-polls: coding/analysis Task runs commonly take 3–5 minutes; pass timeout_secs=240..300 to gemini_wait_for_conversation (returns IMMEDIATELY on completion and emits notifications/progress when progressToken is present). Only fall back locally on real errors or fallback_recommended=true. (4) Do NOT mistake cold-start loading for being offline: gemini_probe_dom auto-waits (12s) and auto-refreshes blank tabs. If logged_in=false with login_wall=false ('Prompt input not found yet'), retry gemini_probe_dom(refresh=true) instead of giving up. (5) Use skills=['name'] to invoke Gemini Web skills via @name, gemini_list_skills/gemini_create_skill/gemini_delete_skill to manage skills, and gemini_list_web_mcps/gemini_add_web_mcp/gemini_remove_web_mcp for custom Web MCP servers."
                    }
                })
            }
            "ping" => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "tools": tool_definitions() }
            }),
            "resources/list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "resources": [] }
            }),
            "prompts/list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "prompts": [] }
            }),
            "tools/call" => {
                let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
                let progress_token = params
                    .get("_meta")
                    .and_then(|m| m.get("progressToken"))
                    .cloned();
                match dispatch_tool_call_with_progress(
                    &cfg,
                    allow_autostart,
                    name,
                    &args,
                    progress_token,
                    &mut out,
                ) {
                    Ok(data) => {
                        let text = serde_json::to_string_pretty(&data).unwrap_or_else(|_| data.to_string());
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "content": [{ "type": "text", "text": text }],
                                "structuredContent": data,
                                "isError": false
                            }
                        })
                    }
                    Err(e) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{ "type": "text", "text": format!("Error: {e}") }],
                            "isError": true
                        }
                    }),
                }
            }
            other => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("Method not found: {other}") }
            }),
        };

        writeln!(out, "{response}")?;
        out.flush()?;
    }
    Ok(())
}

pub fn dispatch_tool_call(
    cfg: &AppConfig,
    allow_autostart: bool,
    name: &str,
    args: &Value,
) -> Result<Value> {
    // Pure local tools that work even when the GUI daemon is stopped.
    match name {
        "gemini_list_modes" => {
            return Ok(json!({
                "task_modes": [
                    { "key": "default", "label": "默认模式" },
                    { "key": "fast", "label": "极速模式" },
                    { "key": "flash", "label": "Flash" },
                    { "key": "thinking", "label": "深度思考" },
                    { "key": "pro", "label": "Pro" },
                    { "key": "task", "label": "任务模式" },
                    { "key": "agent", "label": "Agent 模式" },
                    { "key": "deep_research", "label": "Deep Research" },
                    { "key": "canvas", "label": "Canvas 画布" }
                ],
                "humanize_modes": ["none", "light", "natural"],
                "typing_presets": ["paste", "natural", "careful", "brisk", "stealth"],
                "drive_output_modes": ["off", "auto", "force"],
                "model_options": [
                    { "key": "auto_high", "label": "Auto High（默认推荐：前端→Neon High，后端→Helium High，通用→Highest）" },
                    { "key": "highest", "label": "Highest / 最高阶（Ultra > Pro High > 氦 高 > 氖 高 > Pro）" },
                    { "key": "neon", "label": "Neon High / 氖 高（推荐：前端、UI、CSS、SVG、视觉设计）" },
                    { "key": "neon_xhigh", "label": "Neon XHigh / 氖 超高" },
                    { "key": "helium", "label": "Helium High / 氦 高（推荐：后端、Rust、系统、算法、并发架构）" },
                    { "key": "helium_xhigh", "label": "Helium XHigh / 氦 超高" },
                    { "key": "auto", "label": "保持当前模型（不切换）" },
                    { "key": "hydrogen", "label": "Hydrogen High / 氢 高" },
                    { "key": "carbon", "label": "Carbon High / 碳 高" },
                    { "key": "pro", "label": "Pro（3 Pro / 2.5 Pro / 高级）" },
                    { "key": "flash", "label": "Flash" },
                    { "key": "thinking", "label": "Thinking" }
                ],
                "wait_defaults": {
                    "default_wait_timeout_secs": cfg.default_wait_timeout_secs,
                    "max_sync_wait_secs": cfg.max_sync_wait_secs,
                    "hard_max_sync_wait_secs": crate::config::HARD_MAX_SYNC_WAIT_SECS,
                    "early_return": true,
                    "progress_notifications": true
                },
                "concurrency_defaults": {
                    "max_concurrency": cfg.max_concurrency,
                    "max_concurrency_cap": crate::config::MAX_CONCURRENCY_CAP
                },
                "delegation_policy": "Gemini Web quota is abundant — aggressively delegate coding/UI/analysis subtasks with high-tier models (auto_high/neon/helium/highest), default concurrency 6 (cap 12), and 240–300s waits (instant early return on completion). Invoke skills with skills=['name'] (@name) and manage them via gemini_list_skills / gemini_create_skill / gemini_delete_skill."
            }));
        }
        "gemini_preview_humanize" => {
            let prompt = args
                .get("prompt")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("prompt is required"))?;
            let hmode = match args.get("humanize_mode") {
                None | Some(Value::Null) => cfg.default_humanize_mode,
                Some(Value::String(s)) => HumanizeMode::parse(s)
                    .ok_or_else(|| anyhow::anyhow!("invalid humanize_mode: {s}"))?,
                Some(other) => {
                    anyhow::bail!("invalid humanize_mode: expected string, got {other}")
                }
            };
            let preset = match args.get("typing_preset") {
                None | Some(Value::Null) => cfg.typing_profile.preset,
                Some(Value::String(s)) => TypingPreset::parse(s)
                    .ok_or_else(|| anyhow::anyhow!("invalid typing_preset: {s}"))?,
                Some(other) => {
                    anyhow::bail!("invalid typing_preset: expected string, got {other}")
                }
            };
            let dmode = match args.get("drive_output") {
                None | Some(Value::Null) => DriveOutputMode::Auto,
                Some(Value::String(s)) => DriveOutputMode::parse(s)
                    .ok_or_else(|| anyhow::anyhow!("invalid drive_output: {s}"))?,
                Some(other) => {
                    anyhow::bail!("invalid drive_output: expected string, got {other}")
                }
            };
            let tag = args
                .get("subtask_id")
                .and_then(|v| v.as_str())
                .unwrap_or("preview");
            let folder = args.get("drive_folder_id").and_then(|v| v.as_str());
            let fmt = args.get("expected_output_format").and_then(|v| v.as_str());
            let seed = fastrand::u64(..);
            let h = humanize_prompt(prompt, hmode, dmode, &cfg.drive, tag, fmt, folder, seed);
            let plan = build_typing_plan(&h.output, &preset.profile(), seed.wrapping_add(7));
            let has_att = args
                .get("attachments")
                .and_then(|v| v.as_array())
                .is_some_and(|a| !a.is_empty());
            let warnings: Vec<String> =
                crate::humanizer::detect_missing_attachments_warning(prompt, has_att)
                    .into_iter()
                    .collect();
            let (rec_model, rec_reason) = crate::models::recommend_model_for_prompt(prompt);
            return Ok(json!({
                "humanized": h,
                "typing_telemetry": plan.telemetry,
                "step_count": plan.steps.len(),
                "recommended_model": rec_model,
                "recommended_model_reason": rec_reason,
                "warnings": warnings
            }));
        }
        "gemini_drive_list" => {
            if let Some(client) = BridgeClient::from_env_or_discovery(&cfg.data_dir) {
                if client.get("/api/health").is_ok() {
                    return client.post("/api/drive/list", args);
                }
            }
            let collector = DriveCollector::new(cfg.drive.clone());
            let folder = args.get("folder_id").and_then(|v| v.as_str());
            let query_s = args.get("query").and_then(|v| v.as_str());
            let max = args.get("max").and_then(|v| v.as_u64()).unwrap_or(25) as usize;
            let items = if let Some(q) = query_s.filter(|s| !s.trim().is_empty()) {
                collector.search_by_name(q, folder)?
            } else {
                collector.list_folder(folder, max)?
            };
            return Ok(json!({ "ok": true, "data": items }));
        }
        "gemini_drive_collect" if args.get("conv_id").and_then(|v| v.as_str()).is_none() => {
            if let Some(client) = BridgeClient::from_env_or_discovery(&cfg.data_dir) {
                if client.get("/api/health").is_ok() {
                    return client.post("/api/drive/collect", args);
                }
            }
            let has_explicit_ref = args
                .get("file_id")
                .or_else(|| args.get("drive_url"))
                .and_then(|v| v.as_str())
                .is_some_and(|s| !s.trim().is_empty());
            if allow_autostart && has_explicit_ref {
                if let Ok(client) = connect_or_autostart(cfg, true) {
                    return client.post("/api/drive/collect", args);
                }
            }
            let collector = DriveCollector::new(cfg.drive.clone());
            let file_ref = args
                .get("file_id")
                .or_else(|| args.get("drive_url"))
                .and_then(|v| v.as_str());
            let tag = args
                .get("artifact_tag")
                .or_else(|| args.get("query"))
                .and_then(|v| v.as_str());
            let folder = args.get("folder_id").and_then(|v| v.as_str());
            let fmt = args.get("export_format").and_then(|v| v.as_str());
            let out_dir = ensure_artifact_subdir(&cfg.data_dir);
            let dref = collector.resolve_and_collect(file_ref, tag, folder, &out_dir, fmt)?;
            let preview_chars = args
                .get("preview_chars")
                .and_then(|v| v.as_u64())
                .map(|n| n.min(12_000) as usize)
                .unwrap_or(1_200);
            let mut resp = json!({ "ok": true, "data": dref });
            if preview_chars > 0 {
                resp["preview"] = json!(DriveCollector::read_text_preview(&dref.local_path, preview_chars));
            }
            return Ok(resp);
        }
        "gemini_health" => {
            let autostart = opt_bool_arg(args, "autostart")?.unwrap_or(true);
            let mut q = Vec::new();
            if opt_bool_arg(args, "full")? == Some(true) {
                q.push("full=true".to_string());
            } else {
                if let Some(v) = opt_bool_arg(args, "include_conversations")? {
                    q.push(format!("include_conversations={v}"));
                }
                if let Some(v) = opt_bool_arg(args, "include_config")? {
                    q.push(format!("include_config={v}"));
                }
                if let Some(n) = opt_u64_arg(args, "events_limit")? {
                    if n > 400 {
                        anyhow::bail!("invalid events_limit: {n} (expected 0..=400)");
                    }
                    q.push(format!("events_limit={n}"));
                }
            }
            let path = if q.is_empty() {
                "/api/health".to_string()
            } else {
                format!("/api/health?{}", q.join("&"))
            };
            if let Some(client) = BridgeClient::from_env_or_discovery(&cfg.data_dir) {
                if let Ok(v) = client.get(&path) {
                    return Ok(v.get("data").cloned().unwrap_or(v));
                }
            }
            if allow_autostart && autostart {
                if let Ok(client) = connect_or_autostart(cfg, true) {
                    if let Ok(v) = client.get(&path) {
                        return Ok(v.get("data").cloned().unwrap_or(v));
                    }
                }
            }
            let drive_status = DriveCollector::new(cfg.drive.clone()).probe_status();
            return Ok(json!({
                "daemon_running": false,
                "message": "GUI daemon is not running yet. Pass autostart=true (default in MCP) or launch `gemini-web-mcp daemon` / `gui`.",
                "drive_available": drive_status.installed && drive_status.authenticated,
                "drive_cli_installed": drive_status.installed,
                "drive_cli_authenticated": drive_status.authenticated,
                "drive_auth_note": drive_status.auth_note,
                "webview2_drive_fallback": true,
                "drive_version": drive_status.version,
                "data_dir": cfg.data_dir
            }));
        }
        _ => {}
    }

    let client = connect_or_autostart(cfg, allow_autostart)?;
    match name {
        "gemini_submit_subtask" => client.post("/api/subtasks", args),
        "gemini_batch_dispatch" => client.post("/api/batch", args),
        "gemini_list_conversations" => {
            let mut q = Vec::new();
            if let Some(p) = args.get("parent_task_id").and_then(|v| v.as_str()) {
                q.push(format!("parent_task_id={}", urlencoding_encode(p)));
            }
            if let Some(s) = args.get("state").and_then(|v| v.as_str()) {
                q.push(format!("state={}", urlencoding_encode(s)));
            }
            if let Some(d) = opt_bool_arg(args, "include_details")? {
                q.push(format!("include_details={d}"));
            }
            if let Some(n) = opt_u64_arg(args, "limit")? {
                if !(1..=200).contains(&n) {
                    anyhow::bail!("invalid limit: {n} (expected 1..=200)");
                }
                q.push(format!("limit={n}"));
            }
            if let Some(o) = opt_u64_arg(args, "offset")? {
                q.push(format!("offset={o}"));
            }
            let path = if q.is_empty() {
                "/api/conversations".to_string()
            } else {
                format!("/api/conversations?{}", q.join("&"))
            };
            client.get(&path)
        }
        "gemini_get_conversation" => {
            let cid = args
                .get("conv_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("conv_id is required"))?;
            let mut resp = client.get(&format!("/api/conversations/{}", urlencoding_encode(cid)))?;
            let include_full = args
                .get("include_full_output")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let offset = args.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let limit = args
                .get("limit")
                .and_then(|v| v.as_u64())
                .map(|x| x as usize)
                .unwrap_or(cfg.max_inline_response_chars);

            if !include_full {
                if let Some(data) = resp.get_mut("data").and_then(|v| v.as_object_mut()) {
                    if let Some(text) = data.get("latest_response").and_then(|v| v.as_str()) {
                        let total_chars = text.chars().count();
                        if total_chars > limit || offset > 0 {
                            let end = (offset + limit).min(total_chars);
                            let slice: String = if offset < total_chars {
                                let start_byte = text
                                    .char_indices()
                                    .nth(offset)
                                    .map(|(i, _)| i)
                                    .unwrap_or(text.len());
                                let end_byte = if end >= total_chars {
                                    text.len()
                                } else {
                                    text.char_indices()
                                        .nth(end)
                                        .map(|(i, _)| i)
                                        .unwrap_or(text.len())
                                };
                                text[start_byte..end_byte].to_string()
                            } else {
                                String::new()
                            };
                            data.insert("latest_response".into(), Value::String(slice));
                            data.insert("response_truncated".into(), Value::Bool(end < total_chars));
                            data.insert("total_response_chars".into(), json!(total_chars));
                            data.insert("offset".into(), json!(offset));
                            data.insert("returned_chars".into(), json!(end.saturating_sub(offset)));
                        }
                    }
                    // Also cap historical turn bodies so multi-turn transcripts don't blow up context.
                    if let Some(turns) = data.get_mut("turns").and_then(|v| v.as_array_mut()) {
                        let turn_cap = limit.min(1000);
                        for t in turns.iter_mut() {
                            if let Some(rt) = t.get("response_text").and_then(|v| v.as_str()) {
                                if rt.chars().count() > turn_cap {
                                    let short: String = rt.chars().take(turn_cap).collect();
                                    t["response_text"] = Value::String(format!("{short}... [truncated; pass include_full_output=true]"));
                                }
                            }
                        }
                    }
                }
            }
            Ok(resp)
        }
        "gemini_wait_for_conversation" => client.post("/api/wait", args),
        "gemini_send_followup" => client.post("/api/followup", args),
        "gemini_collect_result" => client.post("/api/collect", args),
        "gemini_set_context_policy" => client.post("/api/policy", args),
        "gemini_delete_conversation" => client.post("/api/delete", args),
        "gemini_focus_conversation" => client.post("/api/focus", args),
        "gemini_probe_dom" => client.post("/api/probe", args),
        "gemini_list_skills" => client.post("/api/skills/list", args),
        "gemini_create_skill" => client.post("/api/skills/create", args),
        "gemini_delete_skill" => client.post("/api/skills/delete", args),
        "gemini_list_web_mcps" => client.post("/api/web-mcp/list", args),
        "gemini_add_web_mcp" => client.post("/api/web-mcp/add", args),
        "gemini_remove_web_mcp" => client.post("/api/web-mcp/remove", args),
        "gemini_drive_list" => client.post("/api/drive/list", args),
        "gemini_drive_collect" => client.post("/api/drive/collect", args),
        "gemini_update_config" => client.post("/api/config", args),
        other => Err(anyhow::anyhow!("unknown tool: {other}")),
    }
}

/// Slice long `gemini_wait_for_conversation` waits into 20s chunks when the MCP client supplies
/// `_meta.progressToken`, emitting `notifications/progress` heartbeats while still returning
/// immediately on task completion.
pub fn dispatch_tool_call_with_progress<W: Write>(
    cfg: &AppConfig,
    allow_autostart: bool,
    name: &str,
    args: &Value,
    progress_token: Option<Value>,
    out: &mut W,
) -> Result<Value> {
    if name != "gemini_wait_for_conversation" || progress_token.is_none() {
        return dispatch_tool_call(cfg, allow_autostart, name, args);
    }
    let token = progress_token.unwrap();
    let client = connect_or_autostart(cfg, allow_autostart)?;
    let requested = args
        .get("timeout_secs")
        .and_then(|v| v.as_u64())
        .unwrap_or(cfg.default_wait_timeout_secs);
    let wait_cap = cfg
        .max_sync_wait_secs
        .clamp(30, crate::config::HARD_MAX_SYNC_WAIT_SECS);
    let target_secs = requested.clamp(1, wait_cap);
    let start = std::time::Instant::now();
    const SLICE_SECS: u64 = 20;

    loop {
        let elapsed_secs = start.elapsed().as_secs_f64();
        let remaining_secs = (target_secs as f64 - elapsed_secs).ceil().max(1.0) as u64;
        let slice = remaining_secs.min(SLICE_SECS);
        let mut slice_args = args.clone();
        if let Some(obj) = slice_args.as_object_mut() {
            obj.insert("timeout_secs".into(), json!(slice));
        }
        let mut resp = client.post("/api/wait", &slice_args)?;
        let total_elapsed = start.elapsed().as_secs_f64();
        let done = resp.get("completed").and_then(|v| v.as_bool()).unwrap_or(false)
            || resp
                .get("fallback")
                .and_then(|f| f.get("fallback_recommended"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
        if done || total_elapsed >= target_secs as f64 {
            if let Some(obj) = resp.as_object_mut() {
                let rounded = (total_elapsed * 10.0).round() / 10.0;
                obj.insert("requested_timeout_secs".into(), json!(requested));
                obj.insert("timeout_cap_secs".into(), json!(wait_cap));
                obj.insert("wait_capped".into(), json!(requested > wait_cap));
                obj.insert("waited_secs".into(), json!(rounded));
                obj.insert(
                    "waited_timeout_secs".into(),
                    json!(total_elapsed.round().min(wait_cap as f64) as u64),
                );
            }
            return Ok(resp);
        }
        let progress_num = total_elapsed.round().min(target_secs as f64) as u64;
        let live = resp
            .get("progress")
            .and_then(|p| p.get("live"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let notif = json!({
            "jsonrpc": "2.0",
            "method": "notifications/progress",
            "params": {
                "progressToken": token,
                "progress": progress_num,
                "total": target_secs,
                "message": format!("Gemini Web working ({progress_num}s/{target_secs}s, live={live})")
            }
        });
        let _ = writeln!(out, "{notif}");
        let _ = out.flush();
    }
}

fn opt_bool_arg(args: &Value, field: &str) -> Result<Option<bool>> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(other) => anyhow::bail!("invalid {field}: expected boolean, got {other}"),
    }
}

fn opt_u64_arg(args: &Value, field: &str) -> Result<Option<u64>> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_u64()
            .map(Some)
            .ok_or_else(|| anyhow::anyhow!("invalid {field}: expected non-negative integer, got {n}")),
        Some(other) => anyhow::bail!("invalid {field}: expected non-negative integer, got {other}"),
    }
}

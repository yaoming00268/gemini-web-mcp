use crate::config::AppConfig;
use crate::drive::{ensure_artifact_subdir, DriveCollector};
use crate::models::{
    ConversationRecord, ConversationState, DaemonInfo, DriveOutputMode, FallbackSignal, SubtaskSpec,
};
use crate::scheduler::Scheduler;
use crate::typing::build_typing_plan;
use crate::humanizer::{detect_missing_attachments_warning, humanize_prompt};

/// Default upper bound on any single blocking HTTP wait call (5 minutes).
/// Can be raised per installation via `config.max_sync_wait_secs` up to `HARD_MAX_SYNC_WAIT_SECS`.
pub const MAX_SYNC_WAIT_SECS: u64 = crate::config::DEFAULT_MAX_SYNC_WAIT_SECS;
use anyhow::{Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use uuid::Uuid;

const MAX_CONCURRENT_HTTP_CONNS: usize = 64;

fn restrict_owner_only_acl(path: &Path) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let user = std::env::var("USERNAME").unwrap_or_default();
        if user.trim().is_empty() {
            return;
        }
        let principal = match std::env::var("USERDOMAIN") {
            Ok(dom) if !dom.trim().is_empty() => format!("{}\\{}", dom.trim(), user.trim()),
            _ => user.trim().to_string(),
        };
        let _ = std::process::Command::new("icacls.exe")
            .arg(path)
            .arg("/inheritance:r")
            .arg("/grant:r")
            .arg(format!("{principal}:(R,W)"))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
}

pub fn write_daemon_info(data_dir: &Path, info: &DaemonInfo) -> Result<()> {
    fs::create_dir_all(data_dir)?;
    let path = AppConfig::daemon_info_path(data_dir);
    let tmp = data_dir.join(format!("daemon.{}.tmp", Uuid::new_v4().simple()));
    fs::write(&tmp, serde_json::to_string_pretty(info)?)?;
    restrict_owner_only_acl(&tmp);
    fs::rename(&tmp, &path)?;
    restrict_owner_only_acl(&path);
    Ok(())
}

pub fn read_daemon_info(data_dir: &Path) -> Option<DaemonInfo> {
    let path = AppConfig::daemon_info_path(data_dir);
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn remove_daemon_info(data_dir: &Path) {
    let _ = fs::remove_file(AppConfig::daemon_info_path(data_dir));
}

pub fn generate_token() -> String {
    format!(
        "{}{}",
        Uuid::new_v4().simple(),
        Uuid::new_v4().simple()
    )
}

#[derive(Clone)]
pub struct BridgeHttpServer {
    scheduler: Scheduler,
    token: String,
    port: u16,
    stop: Arc<AtomicBool>,
}

impl BridgeHttpServer {
    /// Bind on loopback `host:preferred_port`, falling back to ephemeral port if busy.
    pub fn start(
        scheduler: Scheduler,
        host: &str,
        preferred_port: u16,
        token: String,
    ) -> Result<Self> {
        let h = host.trim();
        if !matches!(h.to_ascii_lowercase().as_str(), "127.0.0.1" | "localhost" | "::1" | "[::1]") {
            anyhow::bail!("refusing to bind bridge HTTP server on non-loopback host '{h}'");
        }
        let listener = TcpListener::bind((h, preferred_port))
            .or_else(|_| TcpListener::bind((h, 0)))
            .with_context(|| format!("bind loopback bridge on {h}"))?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let server = Self {
            scheduler,
            token,
            port,
            stop: stop.clone(),
        };

        let me = server.clone();
        let active_conns = Arc::new(AtomicUsize::new(0));
        thread::Builder::new()
            .name("gwm-bridge-http".into())
            .spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let prev = active_conns.fetch_add(1, Ordering::SeqCst);
                            if prev >= MAX_CONCURRENT_HTTP_CONNS {
                                active_conns.fetch_sub(1, Ordering::SeqCst);
                                let _ = stream.set_nonblocking(false);
                                let _ = write_json_response(
                                    &mut stream,
                                    503,
                                    &json!({ "ok": false, "error": "bridge HTTP connection limit reached; retry shortly" }),
                                );
                                continue;
                            }
                            let handler = me.clone();
                            let counter = active_conns.clone();
                            let spawned = thread::Builder::new()
                                .name("gwm-http-conn".into())
                                .spawn(move || {
                                    struct ConnGuard(Arc<AtomicUsize>);
                                    impl Drop for ConnGuard {
                                        fn drop(&mut self) {
                                            self.0.fetch_sub(1, Ordering::SeqCst);
                                        }
                                    }
                                    let _guard = ConnGuard(counter);
                                    // Windows inherits FIONBIO from the non-blocking listener;
                                    // force blocking mode so read_exact/write_all and timeouts work reliably.
                                    if stream.set_nonblocking(false).is_err() {
                                        return;
                                    }
                                    let _ = stream.set_nodelay(true);
                                    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
                                    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
                                    let _ = handler.handle_connection(stream);
                                });
                            if spawned.is_err() {
                                active_conns.fetch_sub(1, Ordering::SeqCst);
                            }
                        }
                        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(25));
                        }
                        Err(_) => {
                            thread::sleep(Duration::from_millis(50));
                        }
                    }
                }
            })
            .context("spawn bridge HTTP server thread")?;
        Ok(server)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    fn handle_connection(&self, mut stream: TcpStream) -> Result<()> {
        const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
        const MAX_HEADERS: usize = 256;

        stream.set_nonblocking(false)?;
        let _ = stream.set_nodelay(true);
        let mut reader = BufReader::new(stream.try_clone()?);
        let req_line = match read_line_limited(&mut reader, 8 * 1024) {
            Ok(Some(l)) => l,
            Ok(None) => return Ok(()),
            Err(e) => {
                drop(reader);
                return write_json_response(
                    &mut stream,
                    400,
                    &json!({ "ok": false, "error": format!("bad request line: {e}") }),
                );
            }
        };
        let parts: Vec<&str> = req_line.split_whitespace().collect();
        if parts.len() < 2 {
            drop(reader);
            return write_json_response(&mut stream, 400, &json!({ "ok": false, "error": "bad request line" }));
        }
        let method = parts[0].to_ascii_uppercase();
        let target = parts[1].to_string();

        let mut headers: HashMap<String, String> = HashMap::new();
        let mut header_count = 0usize;
        let mut conflicting_cl: Option<String> = None;
        loop {
            let line = match read_line_limited(&mut reader, 16 * 1024) {
                Ok(Some(l)) => l,
                Ok(None) => break,
                Err(e) => {
                    drop(reader);
                    return write_json_response(
                        &mut stream,
                        400,
                        &json!({ "ok": false, "error": format!("invalid request header: {e}") }),
                    );
                }
            };
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() {
                break;
            }
            header_count += 1;
            if header_count > MAX_HEADERS {
                drop(reader);
                return write_json_response(
                    &mut stream,
                    400,
                    &json!({ "ok": false, "error": "request headers too large" }),
                );
            }
            if let Some((k, v)) = trimmed.split_once(':') {
                let key = k.trim().to_ascii_lowercase();
                let val = v.trim().to_string();
                if key == "transfer-encoding" {
                    headers
                        .entry(key)
                        .and_modify(|existing| {
                            existing.push_str(", ");
                            existing.push_str(&val);
                        })
                        .or_insert(val);
                } else if key == "content-length" {
                    if let Some(prev) = headers.get(&key) {
                        if prev != &val {
                            conflicting_cl = Some(format!("conflicting Content-Length headers: '{prev}' vs '{val}'"));
                        }
                    } else {
                        headers.insert(key, val);
                    }
                } else {
                    headers.insert(key, val);
                }
            }
        }

        // Authenticate every request using constant-time-like comparison of X-Bridge-Token.
        let provided = headers
            .get("x-bridge-token")
            .map(String::as_str)
            .unwrap_or("");
        if !tokens_equal(provided, &self.token) {
            drop(reader);
            return write_json_response(
                &mut stream,
                401,
                &json!({ "ok": false, "error": "unauthorized: invalid X-Bridge-Token" }),
            );
        }

        // Determine transfer framing before signaling 100 Continue so invalid headers fail fast.
        let mut is_chunked = false;
        if let Some(te) = headers.get("transfer-encoding") {
            let mut te_err: Option<String> = None;
            for tok in te.split(',') {
                let t = tok.trim().to_ascii_lowercase();
                if t.is_empty() {
                    continue;
                }
                if is_chunked {
                    // RFC 9112 §6.1: chunked must be applied at most once and must be the final coding.
                    te_err = Some(format!("invalid transfer-encoding order after chunked: {te}"));
                    break;
                }
                if t == "identity" {
                    continue;
                } else if t == "chunked" {
                    is_chunked = true;
                } else {
                    te_err = Some(format!("unsupported transfer-encoding: {t}"));
                    break;
                }
            }
            if let Some(msg) = te_err {
                drop(reader);
                return write_json_response(&mut stream, 400, &json!({ "ok": false, "error": msg }));
            }
        }

        if !is_chunked {
            if let Some(msg) = conflicting_cl {
                drop(reader);
                return write_json_response(&mut stream, 400, &json!({ "ok": false, "error": msg }));
            }
        }

        let content_len = if is_chunked {
            0
        } else {
            match headers.get("content-length") {
                None => 0,
                Some(raw) => {
                    let s = raw.trim();
                    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
                        drop(reader);
                        return write_json_response(
                            &mut stream,
                            400,
                            &json!({ "ok": false, "error": format!("invalid Content-Length: {raw}") }),
                        );
                    }
                    match s.parse::<usize>() {
                        Ok(n) => n,
                        Err(_) => {
                            drop(reader);
                            return write_json_response(
                                &mut stream,
                                400,
                                &json!({ "ok": false, "error": format!("invalid Content-Length: {raw}") }),
                            );
                        }
                    }
                }
            }
        };
        if !is_chunked && content_len > MAX_BODY_BYTES {
            drop(reader);
            return write_json_response(
                &mut stream,
                413,
                &json!({ "ok": false, "error": "payload too large" }),
            );
        }

        // Handle HTTP/1.1 Expect: 100-continue (used by PowerShell 5.1 Invoke-RestMethod and curl).
        if headers
            .get("expect")
            .map(|v| v.eq_ignore_ascii_case("100-continue"))
            .unwrap_or(false)
        {
            stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
            stream.flush()?;
        }

        let body_buf = if is_chunked {
            match read_chunked_body(&mut reader, MAX_BODY_BYTES) {
                Ok(b) => b,
                Err(ChunkReadError::PayloadTooLarge) => {
                    drop(reader);
                    return write_json_response(
                        &mut stream,
                        413,
                        &json!({ "ok": false, "error": "payload too large" }),
                    );
                }
                Err(ChunkReadError::BadRequest(msg)) => {
                    drop(reader);
                    return write_json_response(
                        &mut stream,
                        400,
                        &json!({ "ok": false, "error": msg }),
                    );
                }
            }
        } else {
            let mut b = vec![0u8; content_len];
            if content_len > 0 {
                if let Err(e) = reader.read_exact(&mut b) {
                    drop(reader);
                    return write_json_response(
                        &mut stream,
                        400,
                        &json!({ "ok": false, "error": format!("incomplete request body: {e}") }),
                    );
                }
            }
            b
        };
        drop(reader);

        let body: Value = if body_buf.is_empty() {
            json!({})
        } else {
            match serde_json::from_slice(&body_buf) {
                Ok(v) => v,
                Err(e) => {
                    return write_json_response(
                        &mut stream,
                        400,
                        &json!({ "ok": false, "error": format!("invalid json body: {e}") }),
                    );
                }
            }
        };

        let (path, query) = match target.split_once('?') {
            Some((p, q)) => (p, parse_query(q)),
            None => (target.as_str(), HashMap::new()),
        };

        let (status, resp) = self.dispatch(&method, path, &query, &body);
        write_json_response(&mut stream, status, &resp)
    }

    fn dispatch(
        &self,
        method: &str,
        path: &str,
        query: &HashMap<String, String>,
        body: &Value,
    ) -> (u16, Value) {
        let store = self.scheduler.store();
        let res: Result<Value> = match (method, path) {
            ("GET", "/api/health") => {
                let full = match parse_query_bool(query, "full") {
                    Ok(v) => v.unwrap_or(false),
                    Err(e) => return (400, json!({ "ok": false, "error": e.to_string() })),
                };
                if full {
                    let mut snap = store.snapshot(self.port);
                    snap.daemon_running = true;
                    Ok(json!({ "ok": true, "data": snap }))
                } else {
                    let include_conversations = match parse_query_bool(query, "include_conversations") {
                        Ok(v) => v.unwrap_or(false),
                        Err(e) => return (400, json!({ "ok": false, "error": e.to_string() })),
                    };
                    let include_config = match parse_query_bool(query, "include_config") {
                        Ok(v) => v.unwrap_or(false),
                        Err(e) => return (400, json!({ "ok": false, "error": e.to_string() })),
                    };
                    let events_limit = match parse_query_usize(query, "events_limit") {
                        Ok(v) => v.unwrap_or(0),
                        Err(e) => return (400, json!({ "ok": false, "error": e.to_string() })),
                    };
                    let summary = store.health_summary(
                        self.port,
                        include_conversations,
                        events_limit,
                        include_config,
                    );
                    Ok(json!({ "ok": true, "data": summary }))
                }
            }
            ("POST", "/api/preview_humanize") => (|| -> Result<Value> {
                let prompt = body.get("prompt").and_then(|v| v.as_str()).unwrap_or("");
                if prompt.trim().is_empty() {
                    anyhow::bail!("prompt is required");
                }
                let cfg = store.config();
                let hmode = parse_optional_enum(
                    body,
                    "humanize_mode",
                    "none|light|natural",
                    crate::config::HumanizeMode::parse,
                )?
                .unwrap_or(cfg.default_humanize_mode);
                let preset = parse_optional_enum(
                    body,
                    "typing_preset",
                    "paste|natural|careful|brisk|stealth",
                    crate::config::TypingPreset::parse,
                )?
                .unwrap_or(cfg.typing_profile.preset);
                let dmode = parse_optional_enum(
                    body,
                    "drive_output",
                    "off|auto|force",
                    DriveOutputMode::parse,
                )?
                .unwrap_or(DriveOutputMode::Auto);
                let tag = body
                    .get("subtask_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("preview");
                let folder = body.get("drive_folder_id").and_then(|v| v.as_str());
                let fmt = body.get("expected_output_format").and_then(|v| v.as_str());
                let seed = fastrand::u64(..);
                let h = humanize_prompt(prompt, hmode, dmode, &cfg.drive, tag, fmt, folder, seed);
                let plan = build_typing_plan(&h.output, &preset.profile(), seed.wrapping_add(7));
                let (rec_model, rec_reason) = crate::models::recommend_model_for_prompt(prompt);
                let has_att = body
                    .get("attachments")
                    .and_then(|v| v.as_array())
                    .is_some_and(|a| !a.is_empty());
                let warnings: Vec<String> = detect_missing_attachments_warning(prompt, has_att)
                    .into_iter()
                    .collect();
                Ok(json!({
                    "ok": true,
                    "data": {
                        "humanized": h,
                        "typing_telemetry": plan.telemetry,
                        "step_count": plan.steps.len(),
                        "recommended_model": rec_model,
                        "recommended_model_reason": rec_reason,
                        "warnings": warnings,
                    }
                }))
            })(),
            ("POST", "/api/subtasks") => {
                let include_details = match parse_optional_bool(body, "include_details") {
                    Ok(v) => v.unwrap_or(false),
                    Err(e) => return (400, json!({ "ok": false, "error": e.to_string() })),
                };
                let parsed: Result<SubtaskSpec> = serde_json::from_value(body.clone()).map_err(Into::into);
                parsed.and_then(|spec| {
                    let wait = spec.wait;
                    let cfg = store.config();
                    let wait_cap = cfg
                        .max_sync_wait_secs
                        .clamp(30, crate::config::HARD_MAX_SYNC_WAIT_SECS);
                    let requested = spec
                        .wait_timeout_secs
                        .unwrap_or(cfg.default_wait_timeout_secs);
                    let capped = requested.clamp(1, wait_cap);
                    let warnings: Vec<String> = detect_missing_attachments_warning(
                        &spec.prompt,
                        !spec.attachments.is_empty() || !spec.attach_dirs.is_empty(),
                    )
                    .into_iter()
                    .collect();
                    let rec = self.scheduler.enqueue_subtask(spec)?;
                    self.scheduler.tick();
                    let wait_start = std::time::Instant::now();
                    let final_rec = if wait {
                        self.scheduler.wait_for_conversation(&rec.conv_id, capped)?
                    } else {
                        rec
                    };
                    let elapsed = wait_start.elapsed().as_secs_f64();
                    let data = record_or_summary(&final_rec, include_details);
                    let mut resp = json!({ "ok": true, "data": data, "warnings": warnings });
                    if wait {
                        attach_wait_meta(&mut resp, &[&final_rec], requested, capped, elapsed);
                    }
                    Ok(resp)
                })
            }
            ("POST", "/api/batch") => {
                let include_details = match parse_optional_bool(body, "include_details") {
                    Ok(v) => v.unwrap_or(false),
                    Err(e) => return (400, json!({ "ok": false, "error": e.to_string() })),
                };
                let parent_id = body
                    .get("parent_task_id")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let wait_all = body.get("wait_all").and_then(|v| v.as_bool()).unwrap_or(false);
                let cfg = store.config();
                let wait_cap = cfg
                    .max_sync_wait_secs
                    .clamp(30, crate::config::HARD_MAX_SYNC_WAIT_SECS);
                let requested = body
                    .get("wait_timeout_secs")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(cfg.default_wait_timeout_secs);
                let capped = requested.clamp(1, wait_cap);
                let specs_val = body.get("subtasks").cloned().unwrap_or_else(|| json!([]));
                let parsed: Result<Vec<SubtaskSpec>> =
                    serde_json::from_value(specs_val).map_err(Into::into);
                parsed.and_then(|specs| {
                    let mut warnings = Vec::new();
                    for s in &specs {
                        if let Some(w) = detect_missing_attachments_warning(
                            &s.prompt,
                            !s.attachments.is_empty() || !s.attach_dirs.is_empty(),
                        ) {
                            let label = s.subtask_id.as_deref().unwrap_or("subtask");
                            warnings.push(format!("[{label}] {w}"));
                        }
                    }
                    let recs = self.scheduler.enqueue_batch(parent_id, specs)?;
                    self.scheduler.tick();
                    let batch_id = recs.first().map(|r| r.parent_task_id.clone()).unwrap_or_default();
                    let wait_start = std::time::Instant::now();
                    let out = if wait_all {
                        self.scheduler.wait_for_batch(&batch_id, capped)
                    } else {
                        recs
                    };
                    let elapsed = wait_start.elapsed().as_secs_f64();
                    let data = records_or_summaries(&out, include_details);
                    let mut resp = json!({ "ok": true, "parent_task_id": batch_id, "warnings": warnings, "data": data });
                    if wait_all {
                        let refs: Vec<&ConversationRecord> = out.iter().collect();
                        attach_wait_meta(&mut resp, &refs, requested, capped, elapsed);
                    }
                    Ok(resp)
                })
            }
            ("GET", "/api/conversations") => {
                let parent = query.get("parent_task_id").map(String::as_str);
                let state = match query.get("state") {
                    Some(s) if !s.trim().is_empty() => match parse_state(s) {
                        Some(st) => Some(st),
                        None => {
                            return (
                                400,
                                json!({ "ok": false, "error": format!("invalid state filter: {s}") }),
                            )
                        }
                    },
                    _ => None,
                };
                let include_details = match parse_query_bool(query, "include_details") {
                    Ok(v) => v.unwrap_or(false),
                    Err(e) => return (400, json!({ "ok": false, "error": e.to_string() })),
                };
                let limit = match parse_query_usize(query, "limit") {
                    Ok(Some(0)) => {
                        return (
                            400,
                            json!({ "ok": false, "error": "invalid query parameter limit='0' (expected 1..=200)" }),
                        )
                    }
                    Ok(Some(n)) if n > 200 => {
                        return (
                            400,
                            json!({ "ok": false, "error": format!("invalid query parameter limit='{n}' (expected 1..=200)") }),
                        )
                    }
                    Ok(v) => v.unwrap_or(20),
                    Err(e) => return (400, json!({ "ok": false, "error": e.to_string() })),
                };
                let offset = match parse_query_usize(query, "offset") {
                    Ok(v) => v.unwrap_or(0),
                    Err(e) => return (400, json!({ "ok": false, "error": e.to_string() })),
                };
                if include_details {
                    let mut list = store.list_conversations(parent, state);
                    list.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
                    let total = list.len();
                    let paged: Vec<_> = list.into_iter().skip(offset).take(limit).collect();
                    let returned = paged.len();
                    let truncated = offset + returned < total;
                    Ok(json!({
                        "ok": true,
                        "total": total,
                        "returned": returned,
                        "offset": offset,
                        "limit": limit,
                        "truncated": truncated,
                        "data": paged
                    }))
                } else {
                    let mut list = store.list_conversation_summaries(parent, state);
                    list.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
                    let total = list.len();
                    let paged: Vec<_> = list.into_iter().skip(offset).take(limit).collect();
                    let returned = paged.len();
                    let truncated = offset + returned < total;
                    Ok(json!({
                        "ok": true,
                        "total": total,
                        "returned": returned,
                        "offset": offset,
                        "limit": limit,
                        "truncated": truncated,
                        "data": paged
                    }))
                }
            }
            ("GET", p) if p.starts_with("/api/conversations/") => {
                let cid = urlencoding_decode(&p["/api/conversations/".len()..]);
                match store.get_conversation_hydrated(&cid) {
                    Some(rec) => Ok(json!({ "ok": true, "data": rec })),
                    None => return (404, json!({ "ok": false, "error": format!("conversation not found: {cid}") })),
                }
            }
            ("POST", "/api/wait") => {
                let include_details = match parse_optional_bool(body, "include_details") {
                    Ok(v) => v.unwrap_or(false),
                    Err(e) => return (400, json!({ "ok": false, "error": e.to_string() })),
                };
                let cfg = store.config();
                let wait_cap = cfg
                    .max_sync_wait_secs
                    .clamp(30, crate::config::HARD_MAX_SYNC_WAIT_SECS);
                let requested = body
                    .get("timeout_secs")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(cfg.default_wait_timeout_secs);
                let capped = requested.clamp(1, wait_cap);
                let wait_start = std::time::Instant::now();
                if let Some(cid) = body.get("conv_id").and_then(|v| v.as_str()) {
                    self.scheduler
                        .wait_for_conversation(cid, capped)
                        .map(|r| {
                            let elapsed = wait_start.elapsed().as_secs_f64();
                            let data = record_or_summary(&r, include_details);
                            let mut resp = json!({ "ok": true, "data": data });
                            attach_wait_meta(&mut resp, &[&r], requested, capped, elapsed);
                            resp
                        })
                } else if let Some(pid) = body.get("parent_task_id").and_then(|v| v.as_str()) {
                    let list = self.scheduler.wait_for_batch(pid, capped);
                    let elapsed = wait_start.elapsed().as_secs_f64();
                    let data = records_or_summaries(&list, include_details);
                    let mut resp = json!({ "ok": true, "data": data });
                    let refs: Vec<&ConversationRecord> = list.iter().collect();
                    attach_wait_meta(&mut resp, &refs, requested, capped, elapsed);
                    Ok(resp)
                } else {
                    Err(anyhow::anyhow!("conv_id or parent_task_id is required"))
                }
            }
            ("POST", "/api/followup") => (|| -> Result<Value> {
                let include_details = parse_optional_bool(body, "include_details")?.unwrap_or(false);
                let cid = body.get("conv_id").and_then(|v| v.as_str()).unwrap_or("");
                let prompt = body.get("prompt").and_then(|v| v.as_str()).unwrap_or("");
                let wait = body.get("wait").and_then(|v| v.as_bool()).unwrap_or(false);
                let cfg = store.config();
                let wait_cap = cfg
                    .max_sync_wait_secs
                    .clamp(30, crate::config::HARD_MAX_SYNC_WAIT_SECS);
                let requested = body
                    .get("wait_timeout_secs")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(cfg.default_wait_timeout_secs);
                let capped = requested.clamp(1, wait_cap);
                let hmode = parse_optional_enum(
                    body,
                    "humanize_mode",
                    "none|light|natural",
                    crate::config::HumanizeMode::parse,
                )?;
                let keep = body.get("keep_context").and_then(|v| v.as_bool());
                let dmode = parse_optional_enum(
                    body,
                    "drive_output",
                    "off|auto|force",
                    DriveOutputMode::parse,
                )?;
                let dfolder = body
                    .get("drive_folder_id")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let model = body
                    .get("model")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                let skills: Vec<String> = match body.get("skills") {
                    None | Some(Value::Null) => Vec::new(),
                    Some(v) => serde_json::from_value(v.clone())
                        .context("invalid skills array (expected array of strings)")?,
                };
                let attachments: Vec<crate::models::AttachmentSpec> = match body.get("attachments") {
                    None | Some(Value::Null) => Vec::new(),
                    Some(v) => serde_json::from_value(v.clone())
                        .context("invalid attachments array")?,
                };
                let attach_dirs: Vec<std::path::PathBuf> = match body.get("attach_dirs") {
                    None | Some(Value::Null) => Vec::new(),
                    Some(v) => serde_json::from_value(v.clone())
                        .context("invalid attach_dirs array")?,
                };
                let strict_attachments = parse_optional_bool(body, "strict_attachments")?.unwrap_or(false);
                // Suppress missing-attachment warning when continuing a conversation that already has
                // attachments or prior turn context.
                let conv_has_context = store.get_conversation(cid).is_some_and(|c| {
                    !c.attachments.is_empty() || !c.attachment_results.is_empty() || !c.turns.is_empty()
                });
                let warnings: Vec<String> = detect_missing_attachments_warning(
                    prompt,
                    !attachments.is_empty() || !attach_dirs.is_empty() || conv_has_context,
                )
                .into_iter()
                .collect();
                let rec = self.scheduler.enqueue_followup_ext(
                    cid,
                    prompt.to_string(),
                    hmode,
                    keep,
                    dmode,
                    dfolder,
                    model,
                    skills,
                    attachments,
                    attach_dirs,
                    strict_attachments,
                )?;
                let wait_start = std::time::Instant::now();
                let out = if wait {
                    self.scheduler.wait_for_conversation(&rec.conv_id, capped)?
                } else {
                    rec
                };
                let elapsed = wait_start.elapsed().as_secs_f64();
                let data = record_or_summary(&out, include_details);
                let mut resp = json!({ "ok": true, "warnings": warnings, "data": data });
                if wait {
                    attach_wait_meta(&mut resp, &[&out], requested, capped, elapsed);
                }
                Ok(resp)
            })(),
            ("POST", "/api/collect") => (|| -> Result<Value> {
                let include_details = parse_optional_bool(body, "include_details")?.unwrap_or(false);
                let cid = body.get("conv_id").and_then(|v| v.as_str()).unwrap_or("");
                self.scheduler
                    .collect_now(cid)
                    .map(|r| json!({ "ok": true, "data": record_or_summary(&r, include_details) }))
            })(),
            ("POST", "/api/policy") => (|| -> Result<Value> {
                let include_details = parse_optional_bool(body, "include_details")?.unwrap_or(false);
                let cid = body.get("conv_id").and_then(|v| v.as_str()).unwrap_or("");
                let keep = body
                    .get("keep_context")
                    .and_then(|v| v.as_bool())
                    .ok_or_else(|| anyhow::anyhow!("keep_context bool is required"))?;
                let auto_del = parse_optional_bool(body, "auto_delete_on_collect")?;
                self.scheduler
                    .set_context_policy(cid, keep, auto_del)
                    .map(|r| json!({ "ok": true, "data": record_or_summary(&r, include_details) }))
            })(),
            ("POST", "/api/delete") => (|| -> Result<Value> {
                let include_details = parse_optional_bool(body, "include_details")?.unwrap_or(false);
                let cid = body.get("conv_id").and_then(|v| v.as_str()).unwrap_or("");
                let force = parse_optional_bool(body, "force")?.unwrap_or(false);
                let purge = parse_optional_bool(body, "purge_local_record")?.unwrap_or(false);
                self.scheduler
                    .delete_conversation(cid, force, purge)
                    .map(|r| json!({ "ok": true, "data": record_or_summary(&r, include_details) }))
            })(),
            ("POST", "/api/focus") => {
                let cid = body.get("conv_id").and_then(|v| v.as_str()).unwrap_or("__login__");
                let url = if cid == "__login__" {
                    store.config().gemini_base_url
                } else {
                    match store.get_conversation(cid) {
                        Some(r) => r.gemini_url,
                        None => {
                            return (
                                404,
                                json!({ "ok": false, "error": format!("conversation not found: {cid}") }),
                            )
                        }
                    }
                };
                self.scheduler.driver().ensure_tab(cid, &url).and_then(|_| {
                    self.scheduler.driver().focus_tab(cid)?;
                    store.set_active_conv(Some(cid.to_string()));
                    Ok(json!({ "ok": true, "active_conv_id": cid, "url": url }))
                })
            }
            ("POST", "/api/probe") => {
                let cfg = store.config();
                if let Some(custom_url) = body
                    .get("url")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    self.scheduler
                        .driver()
                        .probe_url(custom_url, &cfg.selectors)
                        .map(|p| json!({ "ok": true, "data": p }))
                } else {
                    let cid = body
                        .get("conv_id")
                        .and_then(|v| v.as_str())
                        .map(String::from)
                        .or_else(|| store.active_conv_id())
                        .unwrap_or_else(|| "__login__".to_string());
                    let url = if cid == "__login__" {
                        cfg.gemini_base_url.clone()
                    } else {
                        store
                            .get_conversation(&cid)
                            .map(|r| r.gemini_url)
                            .unwrap_or_else(|| cfg.gemini_base_url.clone())
                    };
                    let wait_ready = match parse_optional_bool(body, "wait_ready") {
                        Ok(v) => v.unwrap_or(true),
                        Err(e) => return (400, json!({ "ok": false, "error": e.to_string() })),
                    };
                    let refresh = match parse_optional_bool(body, "refresh") {
                        Ok(v) => v.unwrap_or(false),
                        Err(e) => return (400, json!({ "ok": false, "error": e.to_string() })),
                    };
                    let wait_timeout_secs = body
                        .get("wait_timeout_secs")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(12)
                        .clamp(1, 30);
                    let target_rid = store.get_conversation(&cid).and_then(|r| r.remote_chat_id);
                    let driver = self.scheduler.driver();
                    let start = std::time::Instant::now();
                    let deadline = start + Duration::from_secs(wait_timeout_secs);
                    let mut auto_refreshed = false;
                    (|| -> Result<Value> {
                        driver.ensure_tab(&cid, &url)?;
                        if refresh {
                            driver.navigate_tab(&cid, &url)?;
                            if driver.real_delays() {
                                thread::sleep(Duration::from_millis(900));
                            }
                        }
                        let final_probe = loop {
                            let p = driver.probe(&cid, &cfg.selectors, target_rid.as_deref())?;
                            let definitive = (p.logged_in && !p.login_wall)
                                || p.login_wall
                                || p.challenge_wall
                                || p.rate_limited;
                            if definitive || !wait_ready || std::time::Instant::now() >= deadline {
                                break p;
                            }
                            if driver.real_delays()
                                && !auto_refreshed
                                && !refresh
                                && start.elapsed() >= Duration::from_secs(5)
                                && !p.input_found
                                && !p.login_wall
                                && !p.challenge_wall
                            {
                                let _ = driver.navigate_tab(&cid, &url);
                                auto_refreshed = true;
                                store.log(
                                    "info",
                                    "probe",
                                    Some(&cid),
                                    "Auto-refreshed tab during probe hydration wait",
                                );
                                thread::sleep(Duration::from_millis(1200));
                            } else {
                                thread::sleep(if driver.real_delays() {
                                    Duration::from_millis(650)
                                } else {
                                    Duration::from_millis(15)
                                });
                            }
                        };
                        let page_ready = (final_probe.logged_in && !final_probe.login_wall)
                            || final_probe.login_wall
                            || final_probe.challenge_wall
                            || final_probe.rate_limited;
                        store.set_login_state(
                            final_probe.logged_in && !final_probe.login_wall,
                            final_probe.diagnostic_note.clone().unwrap_or_default(),
                            Some(final_probe.clone()),
                        );
                        let waited = ((start.elapsed().as_secs_f64() * 10.0).round()) / 10.0;
                        Ok(json!({
                            "ok": true,
                            "data": final_probe,
                            "waited_secs": waited,
                            "refreshed": refresh || auto_refreshed,
                            "page_ready": page_ready
                        }))
                    })()
                }
            }
            ("POST", "/api/skills/list") => {
                let query_s = body.get("query").and_then(|v| v.as_str());
                let installed_only = match parse_optional_bool(body, "installed_only") {
                    Ok(v) => v.unwrap_or(false),
                    Err(e) => return (400, json!({ "ok": false, "error": e.to_string() })),
                };
                self.scheduler
                    .driver()
                    .list_skills(query_s, installed_only)
                    .map(|skills| json!({ "ok": true, "count": skills.len(), "data": skills }))
            }
            ("POST", "/api/skills/create") => {
                let parsed: Result<crate::models::CreateSkillRequest> =
                    serde_json::from_value(body.clone()).map_err(Into::into);
                parsed.and_then(|req| {
                    let res = self.scheduler.driver().create_skill(&req)?;
                    store.log(
                        if res.ok { "info" } else { "warn" },
                        "skills",
                        None,
                        format!(
                            "Create skill '{}' => ok={} saved={} verified={}",
                            res.name, res.ok, res.saved, res.verified_in_list
                        ),
                    );
                    Ok(json!({ "ok": true, "data": res }))
                })
            }
            ("POST", "/api/skills/delete") => (|| -> Result<Value> {
                let name = body
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("name is required"))?;
                let res = self.scheduler.driver().delete_skill(name)?;
                store.log(
                    "info",
                    "skills",
                    None,
                    format!("Delete skill '{name}' requested"),
                );
                Ok(json!({ "ok": true, "data": res }))
            })(),
            ("POST", "/api/web-mcp/list") => {
                let apps_url = body.get("apps_url").and_then(|v| v.as_str());
                self.scheduler
                    .driver()
                    .list_web_mcps(apps_url)
                    .map(|data| json!({ "ok": true, "data": data }))
            }
            ("POST", "/api/web-mcp/add") => {
                let parsed: Result<crate::models::AddWebMcpRequest> =
                    serde_json::from_value(body.clone()).map_err(Into::into);
                parsed.and_then(|req| {
                    // Never log client_secret or bearer_token.
                    let label = req
                        .name
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(&req.server_url)
                        .to_string();
                    let res = self.scheduler.driver().add_web_mcp(&req)?;
                    store.log(
                        if res.ok { "info" } else { "warn" },
                        "web_mcp",
                        None,
                        format!(
                            "Add custom Web MCP '{label}' => ok={} applied={} oauth_required={}",
                            res.ok, res.applied, res.oauth_required
                        ),
                    );
                    Ok(json!({ "ok": true, "data": res }))
                })
            }
            ("POST", "/api/web-mcp/remove") => (|| -> Result<Value> {
                let name = body
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("name is required"))?;
                let apps_url = body.get("apps_url").and_then(|v| v.as_str());
                let res = self.scheduler.driver().remove_web_mcp(name, apps_url)?;
                store.log(
                    "info",
                    "web_mcp",
                    None,
                    format!("Remove custom Web MCP '{name}' requested"),
                );
                Ok(json!({ "ok": true, "data": res }))
            })(),
            ("POST", "/api/drive/list") => {
                let cfg = store.config();
                let collector = DriveCollector::new(cfg.drive);
                let folder = body.get("folder_id").and_then(|v| v.as_str());
                let query_s = body.get("query").and_then(|v| v.as_str());
                let max = body.get("max").and_then(|v| v.as_u64()).unwrap_or(25) as usize;
                let res = if let Some(q) = query_s.filter(|s| !s.trim().is_empty()) {
                    collector.search_by_name(q, folder)
                } else {
                    collector.list_folder(folder, max)
                };
                res.map(|items| json!({ "ok": true, "data": items }))
            }
            ("POST", "/api/drive/collect") => {
                let cfg = store.config();
                let collector = DriveCollector::new(cfg.drive);
                let file_ref = body
                    .get("file_id")
                    .or_else(|| body.get("drive_url"))
                    .and_then(|v| v.as_str());
                let tag = body
                    .get("artifact_tag")
                    .or_else(|| body.get("query"))
                    .and_then(|v| v.as_str());
                let folder = body.get("folder_id").and_then(|v| v.as_str());
                let fmt = body.get("export_format").and_then(|v| v.as_str());
                let conv_id = body.get("conv_id").and_then(|v| v.as_str());
                let out_dir = ensure_artifact_subdir(&cfg.data_dir);
                // Prefer embedded WebView2 session fetch when an explicit Drive/Docs URL or ID is provided.
                let wv_attempt = file_ref
                    .filter(|s| !s.trim().is_empty())
                    .map(|ref_s| {
                        self.scheduler
                            .driver()
                            .fetch_drive_via_webview(ref_s, fmt)
                            .and_then(|dl| crate::drive::save_webview_download(&dl, &out_dir))
                    });
                let collected_res = match wv_attempt {
                    Some(Ok(dref)) => Ok((dref, "webview2")),
                    Some(Err(wv_err)) => {
                        store.log(
                            "warn",
                            "drive",
                            conv_id,
                            format!("WebView2 Drive fetch failed ({wv_err}); falling back to gdrive CLI"),
                        );
                        collector
                            .resolve_and_collect(file_ref, tag, folder, &out_dir, fmt)
                            .map(|d| (d, "gdrive"))
                    }
                    None => collector
                        .resolve_and_collect(None, tag, folder, &out_dir, fmt)
                        .map(|d| (d, "gdrive")),
                };
                collected_res.map(|(dref, source)| {
                    if let Some(cid) = conv_id {
                        let _ = store.update_conversation(cid, |c| {
                            c.drive_artifact = Some(dref.clone());
                        });
                    }
                    let preview_chars = body
                        .get("preview_chars")
                        .and_then(|v| v.as_u64())
                        .map(|n| n.min(12_000) as usize)
                        .unwrap_or(1_200);
                    let preview = if preview_chars > 0 {
                        Some(DriveCollector::read_text_preview(&dref.local_path, preview_chars))
                    } else {
                        None
                    };
                    store.log(
                        "info",
                        "drive",
                        conv_id,
                        format!(
                            "Collected Drive file '{}' ({} bytes via {source})",
                            dref.name, dref.size_bytes
                        ),
                    );
                    let mut resp = json!({ "ok": true, "source": source, "data": dref });
                    if let Some(p) = preview {
                        resp["preview"] = json!(p);
                    }
                    resp
                })
            }
            ("POST", "/api/cancel") => (|| -> Result<Value> {
                let include_details = parse_optional_bool(body, "include_details")?.unwrap_or(false);
                let cid = body
                    .get("conv_id")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| anyhow::anyhow!("conv_id is required"))?;
                self.scheduler
                    .cancel_conversation(cid)
                    .map(|r| json!({ "ok": true, "data": record_or_summary(&r, include_details) }))
            })(),
            ("POST", "/api/retry") => (|| -> Result<Value> {
                let include_details = parse_optional_bool(body, "include_details")?.unwrap_or(false);
                let cid = body
                    .get("conv_id")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| anyhow::anyhow!("conv_id is required"))?;
                let reset_remote = parse_optional_bool(body, "reset_remote")?.unwrap_or(false);
                let prompt_override = body
                    .get("prompt")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let wait = parse_optional_bool(body, "wait")?.unwrap_or(false);
                let cfg = store.config();
                let wait_cap = cfg
                    .max_sync_wait_secs
                    .clamp(30, crate::config::HARD_MAX_SYNC_WAIT_SECS);
                let requested = body
                    .get("wait_timeout_secs")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(cfg.default_wait_timeout_secs);
                let capped = requested.clamp(1, wait_cap);
                let rec = self
                    .scheduler
                    .retry_conversation(cid, reset_remote, prompt_override)?;
                let wait_start = std::time::Instant::now();
                let out = if wait {
                    self.scheduler.wait_for_conversation(&rec.conv_id, capped)?
                } else {
                    rec
                };
                let elapsed = wait_start.elapsed().as_secs_f64();
                let data = record_or_summary(&out, include_details);
                let mut resp = json!({ "ok": true, "data": data });
                if wait {
                    attach_wait_meta(&mut resp, &[&out], requested, capped, elapsed);
                }
                Ok(resp)
            })(),
            ("POST", "/api/screenshot") => (|| -> Result<Value> {
                let cfg = store.config();
                let cid = body
                    .get("conv_id")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .or_else(|| store.active_conv_id())
                    .unwrap_or_else(|| "__login__".to_string());
                let save_to_disk = parse_optional_bool(body, "save_to_disk")?.unwrap_or(true);
                let (url, close_after, remote_id, expected_responses) = if cid == "__login__" {
                    (cfg.gemini_base_url.clone(), false, None, 0usize)
                } else {
                    let rec = store
                        .get_conversation(&cid)
                        .ok_or_else(|| anyhow::anyhow!("conversation not found: {cid}"))?;
                    // Do not leak a reopened tab for non-live, non-kept conversations
                    // (e.g. Deleted, Cancelled, Failed, Crashed, Collected).
                    let transient = rec.deleted_remote
                        || (!rec.state.occupies_live_slot()
                            && rec.state != ConversationState::KeptActive);
                    let expected = if rec.deleted_remote { 0 } else { rec.turns.len() };
                    (rec.gemini_url, transient, rec.remote_chat_id, expected)
                };
                let newly_opened = self.scheduler.driver().ensure_tab(&cid, &url)?;
                let real_delays = self.scheduler.driver().real_delays();
                if newly_opened {
                    // Wait for freshly opened/reopened tabs (including cold KeptActive or __login__
                    // tabs after daemon restart) to hydrate DOM/history before capturing preview.
                    if real_delays {
                        thread::sleep(Duration::from_millis(1200));
                    }
                    let probe_attempts = if real_delays { 10 } else { 2 };
                    let mut refreshed = false;
                    for attempt in 0..probe_attempts {
                        if let Ok(p) = self.scheduler.driver().probe(
                            &cid,
                            &cfg.selectors,
                            remote_id.as_deref(),
                        ) {
                            let wall = p.login_wall || p.challenge_wall || p.rate_limited;
                            let hydrated = p.input_found
                                && (expected_responses == 0 || p.response_count > 0);
                            if wall || hydrated {
                                break;
                            }
                            if real_delays && !refreshed && attempt == 4 && !p.input_found {
                                let _ = self.scheduler.driver().navigate_tab(&cid, &url);
                                refreshed = true;
                                thread::sleep(Duration::from_millis(1200));
                                continue;
                            }
                        }
                        if attempt + 1 < probe_attempts && real_delays {
                            thread::sleep(Duration::from_millis(700));
                        }
                    }
                }
                // Retry transient WebView2 CapturePreview readiness errors (e.g. 0x8007139F
                // ERROR_INVALID_STATE on freshly created/reopened tabs whose compositor has not
                // committed its first frame yet).
                let max_attempts = 5;
                let mut png = Err(anyhow::anyhow!("screenshot not attempted"));
                for attempt in 0..max_attempts {
                    match self.scheduler.driver().capture_screenshot(&cid) {
                        Ok(bytes) => {
                            png = Ok(bytes);
                            break;
                        }
                        Err(e) => {
                            let msg = e.to_string();
                            let transient_wv2 = msg.contains("0x8007139F")
                                || msg.contains("CapturePreview")
                                || msg.contains("empty PNG");
                            if attempt + 1 < max_attempts && transient_wv2 {
                                if real_delays {
                                    thread::sleep(Duration::from_millis(600));
                                }
                                continue;
                            }
                            png = Err(e);
                            break;
                        }
                    }
                }
                if close_after {
                    let _ = self.scheduler.driver().close_tab(&cid);
                }
                let png = png?;
                let saved_path = if save_to_disk {
                    let safe_id: String = cid
                        .chars()
                        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                        .collect();
                    let dir = AppConfig::artifacts_dir(&cfg.data_dir);
                    fs::create_dir_all(&dir)?;
                    let p = dir.join(format!("screenshot_{}.png", if safe_id.is_empty() { "tab" } else { &safe_id }));
                    fs::write(&p, &png)?;
                    Some(p)
                } else {
                    None
                };
                let b64 = crate::drive::encode_base64(&png);
                Ok(json!({
                    "ok": true,
                    "data": {
                        "conv_id": cid,
                        "url": url,
                        "mime_type": "image/png",
                        "bytes_len": png.len(),
                        "path": saved_path,
                        "base64": b64
                    }
                }))
            })(),
            ("POST", "/api/window") => (|| -> Result<Value> {
                let visible = body
                    .get("visible")
                    .and_then(|v| v.as_bool())
                    .ok_or_else(|| anyhow::anyhow!("visible bool is required"))?;
                self.scheduler.driver().set_window_visible(visible)?;
                Ok(json!({ "ok": true, "visible": visible }))
            })(),
            ("POST", "/api/shutdown") => self
                .scheduler
                .driver()
                .request_shutdown()
                .map(|_| json!({ "ok": true, "shutting_down": true })),
            ("POST", "/api/config") => store
                .update_config_patch(body)
                .map(|cfg| json!({ "ok": true, "data": cfg })),
            _ => return (404, json!({ "ok": false, "error": format!("unknown route: {method} {path}") })),
        };

        match res {
            Ok(v) => (200, v),
            Err(e) => (400, json!({ "ok": false, "error": e.to_string() })),
        }
    }
}

enum ChunkReadError {
    BadRequest(String),
    PayloadTooLarge,
}

fn read_line_limited<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> std::io::Result<Option<String>> {
    let mut buf = Vec::new();
    loop {
        let avail = reader.fill_buf()?;
        if avail.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            break;
        }
        let pos = avail.iter().position(|&b| b == b'\n');
        let take = pos.map(|i| i + 1).unwrap_or(avail.len());
        if buf.len().saturating_add(take) > max_bytes {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "line exceeds maximum allowed length",
            ));
        }
        buf.extend_from_slice(&avail[..take]);
        reader.consume(take);
        if pos.is_some() {
            break;
        }
    }
    String::from_utf8(buf)
        .map(Some)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

fn strip_strict_crlf<'a>(line: &'a str, label: &str) -> std::result::Result<&'a str, ChunkReadError> {
    let without = line
        .strip_suffix("\r\n")
        .ok_or_else(|| ChunkReadError::BadRequest(format!("missing CRLF on {label}")))?;
    if without.contains('\r') || without.contains('\n') {
        return Err(ChunkReadError::BadRequest(format!("invalid bare CR/LF in {label}")));
    }
    Ok(without)
}

fn read_chunked_body<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> std::result::Result<Vec<u8>, ChunkReadError> {
    let mut out = Vec::new();
    loop {
        let line = match read_line_limited(reader, 4096) {
            Ok(Some(l)) => l,
            Ok(None) => return Err(ChunkReadError::BadRequest("truncated chunked request body".into())),
            Err(e) => return Err(ChunkReadError::BadRequest(format!("chunk size read error: {e}"))),
        };
        let trimmed = strip_strict_crlf(&line, "chunk size line")?;
        let size_hex = trimmed
            .split(';')
            .next()
            .unwrap_or("")
            .trim_end_matches([' ', '\t']);
        if size_hex.is_empty() || !size_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ChunkReadError::BadRequest(format!("invalid chunk size '{size_hex}'")));
        }
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| ChunkReadError::BadRequest(format!("invalid chunk size '{size_hex}'")))?;
        if size == 0 {
            // Drain optional trailer headers until the terminating empty CRLF line.
            for _ in 0..64 {
                let tline = match read_line_limited(reader, 8192) {
                    Ok(Some(l)) => l,
                    Ok(None) => {
                        return Err(ChunkReadError::BadRequest(
                            "truncated chunked trailer terminator".into(),
                        ))
                    }
                    Err(e) => {
                        return Err(ChunkReadError::BadRequest(format!(
                            "chunk trailer read error: {e}"
                        )))
                    }
                };
                if strip_strict_crlf(&tline, "chunk trailer")?.is_empty() {
                    return Ok(out);
                }
            }
            return Err(ChunkReadError::BadRequest("unterminated chunked trailers".into()));
        }
        let new_len = out
            .len()
            .checked_add(size)
            .ok_or(ChunkReadError::PayloadTooLarge)?;
        if new_len > max_bytes {
            return Err(ChunkReadError::PayloadTooLarge);
        }
        let start = out.len();
        out.resize(new_len, 0);
        reader
            .read_exact(&mut out[start..new_len])
            .map_err(|e| ChunkReadError::BadRequest(format!("incomplete chunk payload: {e}")))?;
        let mut crlf = [0u8; 2];
        reader
            .read_exact(&mut crlf)
            .map_err(|e| ChunkReadError::BadRequest(format!("missing CRLF after chunk: {e}")))?;
        if crlf != *b"\r\n" {
            return Err(ChunkReadError::BadRequest("invalid terminator after chunk data".into()));
        }
    }
}

fn parse_optional_bool(body: &Value, field: &str) -> Result<Option<bool>> {
    match body.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(other) => Err(anyhow::anyhow!(
            "invalid {field}: expected boolean, got {other}"
        )),
    }
}

fn parse_optional_enum<T, F>(
    body: &Value,
    field: &str,
    expected: &str,
    parser: F,
) -> Result<Option<T>>
where
    F: FnOnce(&str) -> Option<T>,
{
    match body.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => parser(s)
            .map(Some)
            .ok_or_else(|| anyhow::anyhow!("invalid {field} '{s}' (expected {expected})")),
        Some(other) => Err(anyhow::anyhow!(
            "invalid {field}: expected string ({expected}), got {other}"
        )),
    }
}

fn parse_state(s: &str) -> Option<ConversationState> {
    serde_json::from_value(Value::String(s.trim().to_ascii_lowercase())).ok()
}

fn attach_wait_meta(
    resp: &mut Value,
    records: &[&ConversationRecord],
    requested_timeout: u64,
    capped_timeout: u64,
    elapsed_secs: f64,
) {
    let total = records.len();
    let terminal = records.iter().filter(|r| r.state.is_terminal()).count();
    let live = records.iter().filter(|r| r.state.occupies_live_slot()).count();
    let queued = records
        .iter()
        .filter(|r| matches!(r.state, ConversationState::Queued | ConversationState::WaitingDeps))
        .count();
    let deleted = records.iter().filter(|r| r.deleted_remote).count();
    let kept_active = records
        .iter()
        .filter(|r| r.state == ConversationState::KeptActive)
        .count();
    let challenge_ids: Vec<String> = records
        .iter()
        .filter(|r| r.state == ConversationState::ChallengeRequired)
        .map(|r| r.conv_id.clone())
        .collect();
    let login_ids: Vec<String> = records
        .iter()
        .filter(|r| r.state == ConversationState::LoginRequired)
        .map(|r| r.conv_id.clone())
        .collect();
    let rate_ids: Vec<String> = records
        .iter()
        .filter(|r| r.state == ConversationState::RateLimited)
        .map(|r| r.conv_id.clone())
        .collect();
    let crashed_ids: Vec<String> = records
        .iter()
        .filter(|r| r.state == ConversationState::Crashed)
        .map(|r| r.conv_id.clone())
        .collect();
    let cancelled = records
        .iter()
        .filter(|r| r.state == ConversationState::Cancelled)
        .count();
    let failed = records
        .iter()
        .filter(|r| matches!(r.state, ConversationState::Failed | ConversationState::Crashed))
        .count();
    let fallback = if !challenge_ids.is_empty() {
        FallbackSignal {
            fallback_recommended: true,
            fallback_reason: Some("challenge_required".to_string()),
            retryable: false,
            affected_conv_ids: challenge_ids.clone(),
        }
    } else if !login_ids.is_empty() {
        FallbackSignal {
            fallback_recommended: true,
            fallback_reason: Some("login_required".to_string()),
            retryable: false,
            affected_conv_ids: login_ids.clone(),
        }
    } else if !rate_ids.is_empty() {
        FallbackSignal {
            fallback_recommended: true,
            fallback_reason: Some("rate_limited".to_string()),
            retryable: true,
            affected_conv_ids: rate_ids.clone(),
        }
    } else if !crashed_ids.is_empty() {
        FallbackSignal {
            fallback_recommended: true,
            fallback_reason: Some("crashed".to_string()),
            retryable: true,
            affected_conv_ids: crashed_ids.clone(),
        }
    } else {
        FallbackSignal::default()
    };
    let completed = total == 0 || terminal == total;
    let next_action = if fallback.fallback_recommended {
        "fallback_local"
    } else if completed {
        "done"
    } else {
        "poll_wait"
    };
    if let Some(obj) = resp.as_object_mut() {
        obj.insert("completed".into(), json!(completed));
        obj.insert("timed_out".into(), json!(!completed));
        obj.insert("wait_capped".into(), json!(requested_timeout > capped_timeout));
        obj.insert("requested_timeout_secs".into(), json!(requested_timeout));
        obj.insert("timeout_cap_secs".into(), json!(capped_timeout));
        let rounded_1dp = (elapsed_secs * 10.0).round() / 10.0;
        let actual_secs_u64 = elapsed_secs.round().min(capped_timeout as f64) as u64;
        obj.insert("waited_secs".into(), json!(rounded_1dp));
        obj.insert("waited_timeout_secs".into(), json!(actual_secs_u64));
        obj.insert("next_action".into(), json!(next_action));
        if next_action == "poll_wait" {
            obj.insert(
                "wait_advice".into(),
                json!("Gemini Web is actively running with no error or wall. Coding/analysis Task runs commonly take 3–5 minutes; call gemini_wait_for_conversation with timeout_secs=240..300 (returns immediately upon completion) instead of short polling or rewriting locally."),
            );
        } else if next_action == "done" && !fallback.fallback_recommended {
            if (failed > 0 || cancelled > 0) && deleted == 0 && kept_active == 0 {
                obj.insert(
                    "harvest_advice".into(),
                    json!("Conversation ended without collected output (failed or cancelled). Inspect error/screenshot or call gemini_retry_conversation."),
                );
            } else {
                obj.insert(
                    "harvest_advice".into(),
                    json!("Task complete. Read artifact_path / drive_artifact.local_path and integrate or patch locally rather than regenerating full code/text from scratch."),
                );
            }
        }
        obj.insert("fallback".into(), serde_json::to_value(fallback).unwrap_or(Value::Null));
        obj.insert(
            "progress".into(),
            json!({
                "total": total,
                "terminal": terminal,
                "live": live,
                "queued": queued,
                "deleted": deleted,
                "kept_active": kept_active,
                "challenge_required": challenge_ids.len(),
                "login_required": login_ids.len(),
                "rate_limited": rate_ids.len(),
                "crashed": crashed_ids.len(),
                "cancelled": cancelled,
                "failed": failed,
            }),
        );
    }
}

fn record_or_summary(rec: &ConversationRecord, include_details: bool) -> Value {
    if include_details {
        serde_json::to_value(rec).unwrap_or(Value::Null)
    } else {
        serde_json::to_value(crate::models::ConversationSummary::from(rec)).unwrap_or(Value::Null)
    }
}

fn records_or_summaries(list: &[ConversationRecord], include_details: bool) -> Value {
    if include_details {
        serde_json::to_value(list).unwrap_or(Value::Null)
    } else {
        let summaries: Vec<crate::models::ConversationSummary> = list
            .iter()
            .map(crate::models::ConversationSummary::from)
            .collect();
        serde_json::to_value(summaries).unwrap_or(Value::Null)
    }
}

fn parse_query_bool(query: &HashMap<String, String>, field: &str) -> Result<Option<bool>> {
    match query.get(field) {
        None => Ok(None),
        Some(raw) => match raw.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Ok(Some(true)),
            "false" | "0" | "no" => Ok(Some(false)),
            other => Err(anyhow::anyhow!(
                "invalid query parameter {field}='{other}' (expected true|false)"
            )),
        },
    }
}

fn parse_query_usize(query: &HashMap<String, String>, field: &str) -> Result<Option<usize>> {
    match query.get(field) {
        None => Ok(None),
        Some(raw) => raw
            .trim()
            .parse::<usize>()
            .map(Some)
            .map_err(|_| anyhow::anyhow!("invalid query parameter {field}='{raw}' (expected non-negative integer)")),
    }
}

fn parse_query(q: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in q.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            let dec_k = urlencoding_decode(k);
            let dec_v = urlencoding_decode(v);
            map.insert(dec_k, dec_v);
        }
    }
    map
}

pub fn urlencoding_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push_str(&format!("{b:02X}"));
        }
    }
    out
}

fn urlencoding_decode(s: &str) -> String {
    let mut out = Vec::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((h << 4) | l);
                    i += 2;
                } else {
                    out.push(b'%');
                }
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn tokens_equal(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.bytes().zip(b.bytes()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn write_json_response(stream: &mut TcpStream, status: u16, body: &Value) -> Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        413 => "Payload Too Large",
        _ => "Error",
    };
    let payload = serde_json::to_vec(body)?;
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    let mut frame = Vec::with_capacity(header.len() + payload.len());
    frame.extend_from_slice(header.as_bytes());
    frame.extend_from_slice(&payload);
    stream.write_all(&frame)?;
    stream.flush()?;
    let _ = stream.shutdown(Shutdown::Write);
    Ok(())
}

/// Authenticated HTTP/1.1 loopback client used by `mcp` and `cli` modes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeClient {
    pub host: String,
    pub port: u16,
    pub token: String,
}

impl BridgeClient {
    pub fn from_daemon_info(info: &DaemonInfo) -> Self {
        Self {
            host: info.host.clone(),
            port: info.port,
            token: info.token.clone(),
        }
    }

    pub fn from_env_or_discovery(data_dir: &Path) -> Option<Self> {
        if let (Ok(url_s), Ok(token)) = (
            std::env::var("GWM_BRIDGE_URL"),
            std::env::var("GWM_BRIDGE_TOKEN"),
        ) {
            if let Ok(parsed) = url::Url::parse(&url_s) {
                let host = parsed.host_str().unwrap_or("127.0.0.1").to_string();
                let port = parsed.port_or_known_default().unwrap_or(17865);
                return Some(Self { host, port, token });
            }
        }
        read_daemon_info(data_dir).map(|d| Self::from_daemon_info(&d))
    }

    pub fn get(&self, path: &str) -> Result<Value> {
        self.request("GET", path, None)
    }

    pub fn post(&self, path: &str, body: &Value) -> Result<Value> {
        self.request("POST", path, Some(body))
    }

    pub fn request(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value> {
        let addr = format!("{}:{}", self.host, self.port);
        let mut stream = TcpStream::connect(&addr)
            .with_context(|| format!("connect to Gemini Web MCP daemon at {addr}"))?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(660)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));

        let payload = match body {
            Some(v) => serde_json::to_vec(v)?,
            None => Vec::new(),
        };
        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nX-Bridge-Token: {}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.token,
            payload.len()
        );
        stream.write_all(req.as_bytes())?;
        if !payload.is_empty() {
            stream.write_all(&payload)?;
        }
        stream.flush()?;

        let mut reader = BufReader::new(stream);
        let mut status_line = String::new();
        reader.read_line(&mut status_line)?;
        let status_code = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(500);

        let mut content_len: Option<usize> = None;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 {
                break;
            }
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() {
                break;
            }
            if let Some((k, v)) = trimmed.split_once(':') {
                if k.trim().eq_ignore_ascii_case("content-length") {
                    content_len = v.trim().parse::<usize>().ok();
                }
            }
        }
        let raw_body = if let Some(len) = content_len {
            let mut b = vec![0u8; len];
            reader.read_exact(&mut b)?;
            b
        } else {
            let mut b = Vec::new();
            reader.read_to_end(&mut b)?;
            b
        };
        let val: Value = serde_json::from_slice(&raw_body)
            .with_context(|| format!("invalid daemon JSON response (HTTP {status_code})"))?;
        if status_code >= 400 || !val.get("ok").and_then(|v| v.as_bool()).unwrap_or(true) {
            let err = val
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown daemon error");
            anyhow::bail!("daemon HTTP {status_code}: {err}");
        }
        Ok(val)
    }
}

/// Ensure background WebView2 daemon is running (headless/hidden by default — never pops open GUI).
/// Uses a cross-process lockfile so concurrent MCP/CLI callers never spawn duplicate daemons.
pub fn connect_or_autostart(cfg: &AppConfig, allow_autostart: bool) -> Result<BridgeClient> {
    if let Some(client) = BridgeClient::from_env_or_discovery(&cfg.data_dir) {
        if client.get("/api/health").is_ok() {
            return Ok(client);
        }
    }
    if !allow_autostart || !cfg.auto_start_gui {
        anyhow::bail!(
            "Gemini Web MCP daemon is not running. Start it silently with `gemini-web-mcp daemon` or open GUI with `gemini-web-mcp gui`."
        );
    }

    fs::create_dir_all(&cfg.data_dir)?;
    let lock_path = cfg.data_dir.join("daemon.start.lock");
    let mut we_hold_lock = false;

    for _ in 0..60 {
        if let Some(client) = BridgeClient::from_env_or_discovery(&cfg.data_dir) {
            if client.get("/api/health").is_ok() {
                if we_hold_lock {
                    let _ = fs::remove_file(&lock_path);
                }
                return Ok(client);
            }
        }
        if !we_hold_lock {
            // Reclaim stale lockfile left behind by a crashed starter (> 20s old).
            if let Ok(meta) = fs::metadata(&lock_path) {
                if let Ok(modified) = meta.modified() {
                    if modified.elapsed().unwrap_or_default() > Duration::from_secs(20) {
                        let _ = fs::remove_file(&lock_path);
                    }
                }
            }
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
            {
                Ok(mut f) => {
                    let _ = writeln!(f, "{}", std::process::id());
                    we_hold_lock = true;
                    // Re-check health once more after acquiring lock in case previous starter just finished.
                    if let Some(client) = BridgeClient::from_env_or_discovery(&cfg.data_dir) {
                        if client.get("/api/health").is_ok() {
                            let _ = fs::remove_file(&lock_path);
                            return Ok(client);
                        }
                    }
                    let exe = std::env::current_exe().context("locate current binary")?;
                    if let Err(e) = spawn_detached_daemon(&exe, &cfg.data_dir) {
                        let _ = fs::remove_file(&lock_path);
                        return Err(e);
                    }
                }
                Err(_) => {
                    // Another process is currently starting the daemon; wait for it.
                }
            }
        }
        thread::sleep(Duration::from_millis(250));
    }
    if we_hold_lock {
        let _ = fs::remove_file(&lock_path);
    }
    anyhow::bail!("timed out waiting for auto-started Gemini Web MCP daemon");
}

#[cfg(target_os = "windows")]
fn spawn_detached_daemon(exe: &Path, data_dir: &Path) -> Result<()> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    #[repr(C)]
    #[allow(non_snake_case)]
    struct StartupInfoW {
        cb: u32,
        lpReserved: *mut u16,
        lpDesktop: *mut u16,
        lpTitle: *mut u16,
        dwX: u32,
        dwY: u32,
        dwXSize: u32,
        dwYSize: u32,
        dwXCountChars: u32,
        dwYCountChars: u32,
        dwFillAttribute: u32,
        dwFlags: u32,
        wShowWindow: u16,
        cbReserved2: u16,
        lpReserved2: *mut u8,
        hStdInput: *mut c_void,
        hStdOutput: *mut c_void,
        hStdError: *mut c_void,
    }

    #[repr(C)]
    #[allow(non_snake_case)]
    struct ProcessInformation {
        hProcess: *mut c_void,
        hThread: *mut c_void,
        dwProcessId: u32,
        dwThreadId: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateProcessW(
            lpApplicationName: *const u16,
            lpCommandLine: *mut u16,
            lpProcessAttributes: *mut c_void,
            lpThreadAttributes: *mut c_void,
            bInheritHandles: i32,
            dwCreationFlags: u32,
            lpEnvironment: *mut c_void,
            lpCurrentDirectory: *const u16,
            lpStartupInfo: *const StartupInfoW,
            lpProcessInformation: *mut ProcessInformation,
        ) -> i32;
        fn CloseHandle(hObject: *mut c_void) -> i32;
    }

    fn quote_win_arg(s: &str) -> String {
        if !s.contains([' ', '\t', '"']) {
            return s.to_string();
        }
        let mut out = String::with_capacity(s.len() + 2);
        out.push('"');
        let mut backslashes = 0usize;
        for ch in s.chars() {
            if ch == '\\' {
                backslashes += 1;
            } else if ch == '"' {
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            } else {
                out.extend(std::iter::repeat_n('\\', backslashes));
                backslashes = 0;
                out.push(ch);
            }
        }
        out.extend(std::iter::repeat_n('\\', backslashes * 2));
        out.push('"');
        out
    }

    let exe_s = exe.to_string_lossy();
    let dir_s = data_dir.to_string_lossy();
    let cmd_str = format!(
        "{} --data-dir {} daemon",
        quote_win_arg(&exe_s),
        quote_win_arg(&dir_s)
    );
    let mut cmd_wide: Vec<u16> = std::ffi::OsStr::new(&cmd_str)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let app_wide: Vec<u16> = exe.as_os_str().encode_wide().chain(std::iter::once(0)).collect();

    let si = StartupInfoW {
        cb: std::mem::size_of::<StartupInfoW>() as u32,
        lpReserved: std::ptr::null_mut(),
        lpDesktop: std::ptr::null_mut(),
        lpTitle: std::ptr::null_mut(),
        dwX: 0,
        dwY: 0,
        dwXSize: 0,
        dwYSize: 0,
        dwXCountChars: 0,
        dwYCountChars: 0,
        dwFillAttribute: 0,
        dwFlags: 0x0000_0001, // STARTF_USESHOWWINDOW
        wShowWindow: 0,       // SW_HIDE
        cbReserved2: 0,
        lpReserved2: std::ptr::null_mut(),
        hStdInput: std::ptr::null_mut(),
        hStdOutput: std::ptr::null_mut(),
        hStdError: std::ptr::null_mut(),
    };
    let mut pi = ProcessInformation {
        hProcess: std::ptr::null_mut(),
        hThread: std::ptr::null_mut(),
        dwProcessId: 0,
        dwThreadId: 0,
    };

    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;

    // bInheritHandles = FALSE prevents PowerShell / MCP stdio pipes from staying open after caller exits.
    let ok = unsafe {
        CreateProcessW(
            app_wide.as_ptr(),
            cmd_wide.as_mut_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
            CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS,
            std::ptr::null_mut(),
            std::ptr::null(),
            &si,
            &mut pi,
        )
    };
    if ok == 0 {
        anyhow::bail!(
            "CreateProcessW failed to auto-start hidden daemon: {}",
            std::io::Error::last_os_error()
        );
    }
    unsafe {
        if !pi.hThread.is_null() {
            let _ = CloseHandle(pi.hThread);
        }
        if !pi.hProcess.is_null() {
            let _ = CloseHandle(pi.hProcess);
        }
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn spawn_detached_daemon(exe: &Path, data_dir: &Path) -> Result<()> {
    std::process::Command::new(exe)
        .arg("--data-dir")
        .arg(data_dir)
        .arg("daemon")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context("auto-start hidden daemon")?;
    Ok(())
}

pub fn make_daemon_info(cfg: &AppConfig, port: u16, token: String, driver_kind: &str) -> DaemonInfo {
    DaemonInfo {
        pid: std::process::id(),
        host: cfg.bridge_host.clone(),
        port,
        token,
        started_at: Utc::now(),
        driver_kind: driver_kind.to_string(),
    }
}

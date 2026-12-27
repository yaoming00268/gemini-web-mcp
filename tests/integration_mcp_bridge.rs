use gemini_web_mcp::bridge_http::{generate_token, BridgeClient, BridgeHttpServer};
use gemini_web_mcp::config::AppConfig;
use gemini_web_mcp::driver::MockBrowserDriver;
use gemini_web_mcp::scheduler::Scheduler;
use gemini_web_mcp::state::AppStore;
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

#[test]
fn http_bridge_enforces_token_and_handles_full_cjk_mcp_lifecycle() {
    let dir = std::env::temp_dir().join(format!("gwm-mcp-{}", Uuid::new_v4().simple()));
    let mut cfg = AppConfig::load_or_create(Some(dir.clone())).unwrap();
    cfg.drive.enabled = false;
    let store = AppStore::new(cfg.clone(), "mock").unwrap();
    let mock = MockBrowserDriver::new();
    mock.set_response_generator(|_cid, turn, prompt| {
        format!("中文响应第{turn}轮：{prompt} — {}", "长文本内容".repeat(400))
    });
    let sched = Scheduler::new(store, Arc::new(mock.clone()));
    sched.start();

    let token = generate_token();
    let srv = BridgeHttpServer::start(sched.clone(), "127.0.0.1", 0, token.clone()).unwrap();
    let port = srv.port();

    // 1. Unauthorized token must fail with 401.
    let bad_client = BridgeClient {
        host: "127.0.0.1".into(),
        port,
        token: "wrong-token".into(),
    };
    let unauth = bad_client.get("/api/health");
    assert!(unauth.is_err());
    assert!(unauth.unwrap_err().to_string().contains("401"));

    // 2. Real MCP stdio process connected to the authenticated mock HTTP bridge.
    let exe = env!("CARGO_BIN_EXE_gemini-web-mcp");
    let mut child = Command::new(exe)
        .args(["--data-dir", dir.to_str().unwrap(), "mcp", "--no-autostart"])
        .env("GWM_BRIDGE_URL", format!("http://127.0.0.1:{port}"))
        .env("GWM_BRIDGE_TOKEN", &token)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn gemini-web-mcp mcp");

    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    // Malformed JSON should return -32700 parse error without killing server.
    writeln!(stdin, "{{bad-json").unwrap();
    stdin.flush().unwrap();
    let mut err_line = String::new();
    stdout.read_line(&mut err_line).unwrap();
    let err_v: Value = serde_json::from_str(&err_line).unwrap();
    assert_eq!(err_v["error"]["code"], -32700);

    let mut rpc = |msg: Value| -> Option<Value> {
        let is_notif = msg.get("id").is_none();
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
        if is_notif {
            return None;
        }
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        Some(serde_json::from_str(&line).expect("valid JSON-RPC reply"))
    };

    // Initialize + notification (no output)
    let init = rpc(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} })).unwrap();
    assert_eq!(init["result"]["serverInfo"]["name"], "gemini-web-mcp");
    assert!(rpc(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).is_none());

    // tools/list returns all 23 tools (17 original + 6 skills/web-mcp tools)
    let tools = rpc(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })).unwrap();
    let tool_arr = tools["result"]["tools"].as_array().unwrap();
    assert_eq!(tool_arr.len(), 23);

    // Submit large CJK subtask with keep_context=true and wait=true
    let submit = rpc(json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "gemini_submit_subtask",
            "arguments": {
                "title": "中文子任务",
                "parent_task_id": "group A&B#1",
                "prompt": "请分析分布式事务与幂等设计。",
                "keep_context": true,
                "drive_output": "off",
                "wait": true,
                "wait_timeout_secs": 10
            }
        }
    }))
    .unwrap();
    assert_eq!(submit["result"]["isError"], false);
    let conv_id = submit["result"]["structuredContent"]["data"]["conv_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(submit["result"]["structuredContent"]["data"]["state"], "kept_active");

    // Listing by parent_task_id containing spaces, &, and # returns compact summaries by default.
    let listed = rpc(json!({
        "jsonrpc": "2.0",
        "id": 31,
        "method": "tools/call",
        "params": {
            "name": "gemini_list_conversations",
            "arguments": { "parent_task_id": "group A&B#1" }
        }
    }))
    .unwrap();
    assert_eq!(listed["result"]["isError"], false);
    let listed_arr = listed["result"]["structuredContent"]["data"].as_array().unwrap();
    assert_eq!(listed_arr.len(), 1);
    assert_eq!(listed_arr[0]["turn_count"], 1);
    assert!(listed_arr[0]["response_chars"].as_u64().unwrap() > 1000);
    assert!(listed_arr[0].get("turns").is_none(), "summary must omit turns");
    assert!(listed_arr[0].get("latest_response").is_none(), "summary must omit latest_response");
    assert!(listed_arr[0].get("typing_telemetry").is_none(), "summary must omit typing_telemetry");
    assert!(listed_arr[0].get("raw_prompt").is_none(), "summary must omit raw_prompt");

    // Opt-in include_details=true returns full ConversationRecord entries.
    let listed_full = rpc(json!({
        "jsonrpc": "2.0",
        "id": 311,
        "method": "tools/call",
        "params": {
            "name": "gemini_list_conversations",
            "arguments": { "parent_task_id": "group A&B#1", "include_details": true }
        }
    }))
    .unwrap();
    assert_eq!(listed_full["result"]["isError"], false);
    assert!(listed_full["result"]["structuredContent"]["data"][0].get("turns").is_some());
    assert!(listed_full["result"]["structuredContent"]["data"][0].get("latest_response").is_some());

    // Default gemini_health returns a compact summary without conversations, events, or config.
    let health = rpc(json!({
        "jsonrpc": "2.0",
        "id": 312,
        "method": "tools/call",
        "params": { "name": "gemini_health", "arguments": {} }
    }))
    .unwrap();
    assert_eq!(health["result"]["isError"], false);
    let hdata = &health["result"]["structuredContent"];
    assert_eq!(hdata["daemon_running"], true);
    assert_eq!(hdata["total_conversations"], 1);
    assert_eq!(hdata["conversations_omitted"], true);
    assert_eq!(hdata["events_omitted"], true);
    assert_eq!(hdata["config_omitted"], true);
    assert!(hdata["events_total"].as_u64().unwrap() > 0);
    assert!(hdata.get("conversations").is_none());
    assert!(hdata.get("events").is_none());
    assert!(hdata.get("config").is_none());

    // Selective opt-in expansion returns ConversationSummary entries, bounded events, and config.
    let health_sel = rpc(json!({
        "jsonrpc": "2.0",
        "id": 313,
        "method": "tools/call",
        "params": {
            "name": "gemini_health",
            "arguments": { "include_conversations": true, "events_limit": 2, "include_config": true }
        }
    }))
    .unwrap();
    assert_eq!(health_sel["result"]["isError"], false);
    let hs = &health_sel["result"]["structuredContent"];
    assert_eq!(hs["conversations_omitted"], false);
    assert_eq!(hs["config_omitted"], false);
    assert_eq!(hs["conversations"].as_array().unwrap().len(), 1);
    assert!(hs["conversations"][0].get("turns").is_none());
    assert!(hs["events"].as_array().unwrap().len() <= 2);
    assert!(hs.get("config").is_some());

    // Legacy full=true snapshot keeps turns and telemetry and is strictly larger than compact health.
    let health_full = rpc(json!({
        "jsonrpc": "2.0",
        "id": 314,
        "method": "tools/call",
        "params": { "name": "gemini_health", "arguments": { "full": true } }
    }))
    .unwrap();
    assert_eq!(health_full["result"]["isError"], false);
    let hf = &health_full["result"]["structuredContent"];
    assert!(hf["conversations"][0].get("turns").is_some());
    assert!(hf["conversations"][0].get("latest_response").is_some());
    assert!(
        serde_json::to_string(hdata).unwrap().len()
            < serde_json::to_string(hf).unwrap().len()
    );

    // Invalid types on health / list args return isError: true.
    let bad_health = rpc(json!({
        "jsonrpc": "2.0",
        "id": 315,
        "method": "tools/call",
        "params": { "name": "gemini_health", "arguments": { "events_limit": "abc" } }
    }))
    .unwrap();
    assert_eq!(bad_health["result"]["isError"], true);
    let bad_events_range = rpc(json!({
        "jsonrpc": "2.0",
        "id": 316,
        "method": "tools/call",
        "params": { "name": "gemini_health", "arguments": { "events_limit": 999 } }
    }))
    .unwrap();
    assert_eq!(bad_events_range["result"]["isError"], true);
    let bad_list_details = rpc(json!({
        "jsonrpc": "2.0",
        "id": 317,
        "method": "tools/call",
        "params": { "name": "gemini_list_conversations", "arguments": { "include_details": 123 } }
    }))
    .unwrap();
    assert_eq!(bad_list_details["result"]["isError"], true);

    // Invalid query params directly on HTTP bridge must return HTTP 400.
    let http_client = BridgeClient {
        host: "127.0.0.1".into(),
        port,
        token: token.clone(),
    };
    assert!(http_client.get("/api/health?full=maybe").unwrap_err().to_string().contains("HTTP 400"));
    assert!(http_client.get("/api/health?events_limit=abc").unwrap_err().to_string().contains("HTTP 400"));
    assert!(http_client.get("/api/conversations?include_details=wat").unwrap_err().to_string().contains("HTTP 400"));
    assert!(http_client.get("/api/conversations?limit=0").unwrap_err().to_string().contains("HTTP 400"));
    assert!(http_client.get("/api/conversations?limit=999").unwrap_err().to_string().contains("HTTP 400"));

    // Health exposes structured fallback signal and wall counts.
    assert_eq!(hdata["fallback"]["fallback_recommended"], false);
    assert_eq!(hdata["challenge_required_conversations"], 0);
    assert_eq!(hdata["login_required_conversations"], 0);
    assert_eq!(hdata["rate_limited_conversations"], 0);

    // Wait allows 240s un-capped and caps >MAX_SYNC_WAIT_SECS (300s).
    let wait_240 = rpc(json!({
        "jsonrpc": "2.0",
        "id": 3180,
        "method": "tools/call",
        "params": {
            "name": "gemini_wait_for_conversation",
            "arguments": { "conv_id": conv_id, "timeout_secs": 240 }
        }
    }))
    .unwrap();
    assert_eq!(wait_240["result"]["structuredContent"]["wait_capped"], false);
    assert_eq!(wait_240["result"]["structuredContent"]["timeout_cap_secs"], 240);

    let wait_resp = rpc(json!({
        "jsonrpc": "2.0",
        "id": 318,
        "method": "tools/call",
        "params": {
            "name": "gemini_wait_for_conversation",
            "arguments": { "conv_id": conv_id, "timeout_secs": 999 }
        }
    }))
    .unwrap();
    assert_eq!(wait_resp["result"]["isError"], false);
    let w = &wait_resp["result"]["structuredContent"];
    assert_eq!(w["wait_capped"], true);
    assert_eq!(w["timeout_cap_secs"], 300);
    assert!(w["waited_timeout_secs"].as_u64().unwrap() < 10);
    assert!(w["waited_secs"].as_f64().is_some());
    assert_eq!(w["completed"], true);
    assert_eq!(w["timed_out"], false);
    assert_eq!(w["next_action"], "done");
    assert_eq!(w["progress"]["total"], 1);
    assert_eq!(w["fallback"]["fallback_recommended"], false);
    assert!(w["data"].get("turns").is_none(), "wait must return compact summary by default");
    assert!(w["data"].get("latest_response").is_none(), "wait must omit latest_response by default");
    assert!(w["data"].get("raw_prompt").is_none(), "wait must omit raw_prompt by default");

    // Skills CRUD + @skill invocation + Custom Web MCP + probe_url end-to-end checks.
    let bad_skill = rpc(json!({
        "jsonrpc": "2.0",
        "id": 3200,
        "method": "tools/call",
        "params": {
            "name": "gemini_create_skill",
            "arguments": { "name": "evil", "editor_url": "https://example.com/evil" }
        }
    }))
    .unwrap();
    assert_eq!(bad_skill["result"]["isError"], true);

    let created_skill = rpc(json!({
        "jsonrpc": "2.0",
        "id": 3201,
        "method": "tools/call",
        "params": {
            "name": "gemini_create_skill",
            "arguments": {
                "name": "clean-coder",
                "description": "Write clean Rust code",
                "instructions": "Prefer idiomatic Rust"
            }
        }
    }))
    .unwrap();
    assert_eq!(created_skill["result"]["isError"], false);
    assert_eq!(created_skill["result"]["structuredContent"]["data"]["verified_in_list"], true);

    let listed_skills = rpc(json!({
        "jsonrpc": "2.0",
        "id": 3202,
        "method": "tools/call",
        "params": {
            "name": "gemini_list_skills",
            "arguments": { "query": "clean", "installed_only": true }
        }
    }))
    .unwrap();
    assert_eq!(listed_skills["result"]["structuredContent"]["count"], 1);

    let skill_submit = rpc(json!({
        "jsonrpc": "2.0",
        "id": 3203,
        "method": "tools/call",
        "params": {
            "name": "gemini_submit_subtask",
            "arguments": {
                "prompt": "写一个简短的 Rust 函数",
                "skills": ["@clean-coder", "clean-coder", "技巧"],
                "drive_output": "off",
                "wait": true
            }
        }
    }))
    .unwrap();
    assert_eq!(skill_submit["result"]["isError"], false);
    let skill_res = skill_submit["result"]["structuredContent"]["data"]["skill_results"]
        .as_array()
        .unwrap();
    assert_eq!(skill_res.len(), 2, "duplicate skill names should be deduplicated");
    assert_eq!(skill_res[0]["applied"], true);
    assert_eq!(skill_res[0]["method"], "mention_chip");
    assert_eq!(skill_res[1]["applied"], false);
    assert_eq!(skill_res[1]["method"], "inline_text");

    let del_skill = rpc(json!({
        "jsonrpc": "2.0",
        "id": 3204,
        "method": "tools/call",
        "params": { "name": "gemini_delete_skill", "arguments": { "name": "clean-coder" } }
    }))
    .unwrap();
    assert_eq!(del_skill["result"]["structuredContent"]["data"]["removed"], true);

    // Custom Web MCP rejects non-https URL and never echoes secrets.
    let bad_mcp = rpc(json!({
        "jsonrpc": "2.0",
        "id": 3210,
        "method": "tools/call",
        "params": { "name": "gemini_add_web_mcp", "arguments": { "server_url": "http://insecure.example.com/mcp" } }
    }))
    .unwrap();
    assert_eq!(bad_mcp["result"]["isError"], true);

    let secret_sentinel = "SUPER_SECRET_TOKEN_XYZ_999";
    let add_mcp = rpc(json!({
        "jsonrpc": "2.0",
        "id": 3211,
        "method": "tools/call",
        "params": {
            "name": "gemini_add_web_mcp",
            "arguments": {
                "server_url": "https://mcp.example.com/mcp",
                "name": "MyMCP",
                "client_id": "cid-1",
                "client_secret": secret_sentinel
            }
        }
    }))
    .unwrap();
    assert_eq!(add_mcp["result"]["isError"], false);
    assert!(!add_mcp.to_string().contains(secret_sentinel), "client_secret must never be echoed");

    let list_mcp = rpc(json!({
        "jsonrpc": "2.0",
        "id": 3212,
        "method": "tools/call",
        "params": { "name": "gemini_list_web_mcps", "arguments": {} }
    }))
    .unwrap();
    assert_eq!(list_mcp["result"]["structuredContent"]["data"]["apps"].as_array().unwrap().len(), 1);

    let rm_mcp = rpc(json!({
        "jsonrpc": "2.0",
        "id": 3213,
        "method": "tools/call",
        "params": { "name": "gemini_remove_web_mcp", "arguments": { "name": "MyMCP" } }
    }))
    .unwrap();
    assert_eq!(rm_mcp["result"]["structuredContent"]["data"]["removed"], true);

    // probe_dom accepts gemini.google.com URL and rejects external host.
    let probe_ok = rpc(json!({
        "jsonrpc": "2.0",
        "id": 3220,
        "method": "tools/call",
        "params": { "name": "gemini_probe_dom", "arguments": { "url": "https://gemini.google.com/usage" } }
    }))
    .unwrap();
    assert_eq!(probe_ok["result"]["isError"], false);
    // probe_dom waits through transient cold-start warmup probes and supports refresh=true.
    mock.set_probe_warmup_failures("__login__", 2);
    let probe_warm = rpc(json!({
        "jsonrpc": "2.0",
        "id": 3222,
        "method": "tools/call",
        "params": { "name": "gemini_probe_dom", "arguments": { "conv_id": "__login__" } }
    }))
    .unwrap();
    assert_eq!(probe_warm["result"]["isError"], false);
    assert_eq!(probe_warm["result"]["structuredContent"]["data"]["logged_in"], true);
    assert_eq!(probe_warm["result"]["structuredContent"]["page_ready"], true);

    let before_refresh = mock.refresh_calls().len();
    let probe_ref = rpc(json!({
        "jsonrpc": "2.0",
        "id": 3223,
        "method": "tools/call",
        "params": { "name": "gemini_probe_dom", "arguments": { "conv_id": "__login__", "refresh": true } }
    }))
    .unwrap();
    assert_eq!(probe_ref["result"]["isError"], false);
    assert_eq!(probe_ref["result"]["structuredContent"]["refreshed"], true);
    assert!(mock.refresh_calls().len() > before_refresh);

    let probe_bad = rpc(json!({
        "jsonrpc": "2.0",
        "id": 3221,
        "method": "tools/call",
        "params": { "name": "gemini_probe_dom", "arguments": { "url": "https://example.com/bad" } }
    }))
    .unwrap();
    assert_eq!(probe_bad["result"]["isError"], true);

    // Opt-in include_details=true on wait returns full ConversationRecord.
    let wait_full = rpc(json!({
        "jsonrpc": "2.0",
        "id": 3181,
        "method": "tools/call",
        "params": {
            "name": "gemini_wait_for_conversation",
            "arguments": { "conv_id": conv_id, "timeout_secs": 5, "include_details": true }
        }
    }))
    .unwrap();
    assert!(wait_full["result"]["structuredContent"]["data"].get("turns").is_some());

    // Followup on an existing conversation with prior turns suppresses missing-attachment warnings.
    let fu_resp = rpc(json!({
        "jsonrpc": "2.0",
        "id": 3182,
        "method": "tools/call",
        "params": {
            "name": "gemini_send_followup",
            "arguments": { "conv_id": conv_id, "prompt": "继续重构 src/main.rs 并补充边界测试", "wait": true, "wait_timeout_secs": 10 }
        }
    }))
    .unwrap();
    assert_eq!(fu_resp["result"]["isError"], false);
    assert!(fu_resp["result"]["structuredContent"]["warnings"].as_array().unwrap().is_empty());
    assert!(fu_resp["result"]["structuredContent"]["data"].get("turns").is_none());
    assert!(fu_resp["result"]["structuredContent"]["data"].get("latest_response").is_none());

    // Preview warns when code/refactor prompt lacks attachments.
    let warn_prev = rpc(json!({
        "jsonrpc": "2.0",
        "id": 319,
        "method": "tools/call",
        "params": {
            "name": "gemini_preview_humanize",
            "arguments": { "prompt": "请重构 src/main.rs 并拆分模块" }
        }
    }))
    .unwrap();
    assert_eq!(warn_prev["result"]["isError"], false);
    assert!(!warn_prev["result"]["structuredContent"]["warnings"].as_array().unwrap().is_empty());

    // Invalid state filter must return error instead of silently returning everything.
    let bad_state = rpc(json!({
        "jsonrpc": "2.0",
        "id": 32,
        "method": "tools/call",
        "params": {
            "name": "gemini_list_conversations",
            "arguments": { "state": "bogus_state" }
        }
    }))
    .unwrap();
    assert_eq!(bad_state["result"]["isError"], true);

    // Paged read of large response also truncates historical turn response bodies.
    let paged = rpc(json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "tools/call",
        "params": {
            "name": "gemini_get_conversation",
            "arguments": { "conv_id": conv_id, "offset": 0, "limit": 120 }
        }
    }))
    .unwrap();
    assert_eq!(paged["result"]["structuredContent"]["data"]["response_truncated"], true);
    assert_eq!(paged["result"]["structuredContent"]["data"]["returned_chars"], 120);
    let turn0_len = paged["result"]["structuredContent"]["data"]["turns"][0]["response_text"]
        .as_str()
        .unwrap()
        .chars()
        .count();
    assert!(turn0_len < 300, "historical turn body should be truncated, got {turn0_len} chars");

    // Unknown tool returns isError: true cleanly
    let unknown = rpc(json!({
        "jsonrpc": "2.0",
        "id": 5,
        "method": "tools/call",
        "params": { "name": "nonexistent_tool", "arguments": {} }
    }))
    .unwrap();
    assert_eq!(unknown["result"]["isError"], true);

    // Non-string enum on local gemini_preview_humanize must return isError: true instead of silently coercing.
    let bad_preview = rpc(json!({
        "jsonrpc": "2.0",
        "id": 51,
        "method": "tools/call",
        "params": {
            "name": "gemini_preview_humanize",
            "arguments": { "prompt": "hi", "humanize_mode": 123 }
        }
    }))
    .unwrap();
    assert_eq!(bad_preview["result"]["isError"], true);

    // Delete explicitly
    let del = rpc(json!({
        "jsonrpc": "2.0",
        "id": 6,
        "method": "tools/call",
        "params": { "name": "gemini_delete_conversation", "arguments": { "conv_id": conv_id } }
    }))
    .unwrap();
    assert_eq!(del["result"]["structuredContent"]["data"]["state"], "deleted");
    assert!(del["result"]["structuredContent"]["data"].get("turns").is_none());
    assert!(del["result"]["structuredContent"]["data"].get("latest_response").is_none());

    drop(stdin);
    let status = child.wait().unwrap();
    assert!(status.success());

    srv.stop();
    sched.stop();
    let _ = fs::remove_dir_all(dir);
}

fn raw_http_exchange(port: u16, raw_req: &[u8]) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect bridge");
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
    s.write_all(raw_req).unwrap();
    s.flush().unwrap();
    let mut resp = String::new();
    s.read_to_string(&mut resp).expect("read full HTTP response to clean FIN");
    let status = resp
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(0);
    (status, resp)
}

#[test]
fn http_bridge_handles_100_continue_chunked_and_rejects_invalid_enums() {
    let dir = std::env::temp_dir().join(format!("gwm-http-{}", Uuid::new_v4().simple()));
    let mut cfg = AppConfig::load_or_create(Some(dir.clone())).unwrap();
    cfg.drive.enabled = false;
    let store = AppStore::new(cfg, "mock").unwrap();
    let mock = MockBrowserDriver::new();
    let sched = Scheduler::new(store, Arc::new(mock.clone()));
    sched.start();

    let token = generate_token();
    let srv = BridgeHttpServer::start(sched.clone(), "127.0.0.1", 0, token.clone()).unwrap();
    let port = srv.port();

    // 1. Expect: 100-continue with body sent in a separate packet after server responds 100 Continue.
    {
        let body = r#"{"prompt":"CONSTRAINTS: 不要省略测试。"}"#;
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let hdr = format!(
            "POST /api/preview_humanize HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Bridge-Token: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nExpect: 100-continue\r\nConnection: Keep-Alive\r\n\r\n",
            body.len()
        );
        s.write_all(hdr.as_bytes()).unwrap();
        s.flush().unwrap();

        let mut reader = BufReader::new(s.try_clone().unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert!(line.starts_with("HTTP/1.1 100 Continue"), "unexpected interim response: {line}");
        line.clear();
        reader.read_line(&mut line).unwrap();
        assert_eq!(line, "\r\n");

        std::thread::sleep(Duration::from_millis(60));
        s.write_all(body.as_bytes()).unwrap();
        s.flush().unwrap();

        let mut rest = String::new();
        reader.read_to_string(&mut rest).expect("read final response after 100-continue");
        assert!(rest.starts_with("HTTP/1.1 200 OK"), "got: {rest}");
        assert!(rest.contains("注意：不要省略测试。"), "got: {rest}");
    }

    // 2. Valid Transfer-Encoding: chunked request split across two chunks (with extension + uppercase hex + trailer).
    let payload = r#"{"prompt":"chunked ok","humanize_mode":"none","typing_preset":"brisk","drive_output":"off"}"#;
    let (p1, p2) = payload.split_at(26);
    let chunked_req = format!(
        "POST /api/preview_humanize HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Bridge-Token: {token}\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n{:X};ext=val\r\n{p1}\r\n{:x}\r\n{p2}\r\n0\r\nX-Trailer: done\r\n\r\n",
        p1.len(),
        p2.len()
    );
    let (st, resp) = raw_http_exchange(port, chunked_req.as_bytes());
    assert_eq!(st, 200, "resp={resp}");
    assert!(resp.contains("chunked ok"));

    // 2b. Expect: 100-continue combined with Transfer-Encoding: chunked.
    {
        let payload = r#"{"prompt":"chunked 100","humanize_mode":"none"}"#;
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let hdr = format!(
            "POST /api/preview_humanize HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Bridge-Token: {token}\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nExpect: 100-continue\r\n\r\n"
        );
        s.write_all(hdr.as_bytes()).unwrap();
        s.flush().unwrap();
        let mut reader = BufReader::new(s.try_clone().unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert!(line.starts_with("HTTP/1.1 100 Continue"), "unexpected: {line}");
        line.clear();
        reader.read_line(&mut line).unwrap();
        assert_eq!(line, "\r\n");

        let chunked_body = format!("{:x}\r\n{payload}\r\n0\r\n\r\n", payload.len());
        s.write_all(chunked_body.as_bytes()).unwrap();
        s.flush().unwrap();
        let mut rest = String::new();
        reader.read_to_string(&mut rest).unwrap();
        assert!(rest.starts_with("HTTP/1.1 200 OK"), "got: {rest}");
        assert!(rest.contains("chunked 100"), "got: {rest}");
    }

    // 3. Malformed / oversized chunked requests and invalid headers (all use valid 0x11 payload length so error is framing).
    let valid_pay = r#"{"prompt":"test"}"#;
    assert_eq!(valid_pay.len(), 0x11);

    let bad_chunk = format!(
        "POST /api/preview_humanize HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Bridge-Token: {token}\r\nTransfer-Encoding: chunked\r\n\r\nZZ\r\nhello\r\n0\r\n\r\n"
    );
    let (st, r) = raw_http_exchange(port, bad_chunk.as_bytes());
    assert_eq!(st, 400);
    assert!(r.contains("invalid chunk size"), "got: {r}");

    let plus_chunk = format!(
        "POST /api/preview_humanize HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Bridge-Token: {token}\r\nTransfer-Encoding: chunked\r\n\r\n+11\r\n{valid_pay}\r\n0\r\n\r\n"
    );
    let (st, r) = raw_http_exchange(port, plus_chunk.as_bytes());
    assert_eq!(st, 400, "got: {r}");
    assert!(r.contains("invalid chunk size"), "got: {r}");

    let lf_chunk = format!(
        "POST /api/preview_humanize HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Bridge-Token: {token}\r\nTransfer-Encoding: chunked\r\n\r\n11\n{valid_pay}\r\n0\r\n\r\n"
    );
    let (st, r) = raw_http_exchange(port, lf_chunk.as_bytes());
    assert_eq!(st, 400, "got: {r}");
    assert!(r.contains("missing CRLF"), "got: {r}");

    let dbl_chunk = format!(
        "POST /api/preview_humanize HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Bridge-Token: {token}\r\nTransfer-Encoding: chunked, chunked\r\n\r\n11\r\n{valid_pay}\r\n0\r\n\r\n"
    );
    let (st, r) = raw_http_exchange(port, dbl_chunk.as_bytes());
    assert_eq!(st, 400, "got: {r}");
    assert!(r.contains("transfer-encoding"), "got: {r}");

    let chunk_then_ident = format!(
        "POST /api/preview_humanize HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Bridge-Token: {token}\r\nTransfer-Encoding: chunked, identity\r\n\r\n11\r\n{valid_pay}\r\n0\r\n\r\n"
    );
    let (st, r) = raw_http_exchange(port, chunk_then_ident.as_bytes());
    assert_eq!(st, 400, "got: {r}");
    assert!(r.contains("transfer-encoding"), "got: {r}");

    let bad_crlf = format!(
        "POST /api/preview_humanize HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Bridge-Token: {token}\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nhiXX0\r\n\r\n"
    );
    assert_eq!(raw_http_exchange(port, bad_crlf.as_bytes()).0, 400);

    let big_chunk = format!(
        "POST /api/preview_humanize HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Bridge-Token: {token}\r\nTransfer-Encoding: chunked\r\n\r\n1000001\r\n"
    );
    assert_eq!(raw_http_exchange(port, big_chunk.as_bytes()).0, 413);

    let bad_te = format!(
        "POST /api/preview_humanize HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Bridge-Token: {token}\r\nTransfer-Encoding: gzip\r\n\r\n"
    );
    assert_eq!(raw_http_exchange(port, bad_te.as_bytes()).0, 400);

    let bad_cl = format!(
        "POST /api/preview_humanize HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Bridge-Token: {token}\r\nContent-Length: nope\r\n\r\n"
    );
    assert_eq!(raw_http_exchange(port, bad_cl.as_bytes()).0, 400);

    let plus_cl = format!(
        "POST /api/preview_humanize HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Bridge-Token: {token}\r\nContent-Length: +17\r\n\r\n{valid_pay}"
    );
    let (st, r) = raw_http_exchange(port, plus_cl.as_bytes());
    assert_eq!(st, 400, "got: {r}");
    assert!(r.contains("invalid Content-Length"), "got: {r}");

    let dup_cl = format!(
        "POST /api/preview_humanize HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Bridge-Token: {token}\r\nContent-Length: 10\r\nContent-Length: 17\r\n\r\n{valid_pay}"
    );
    let (st, r) = raw_http_exchange(port, dup_cl.as_bytes());
    assert_eq!(st, 400, "got: {r}");
    assert!(r.contains("conflicting Content-Length"), "got: {r}");

    // 4. Invalid enum/bool values on /api/preview_humanize, /api/followup, /api/policy, /api/delete must return HTTP 400.
    let client = BridgeClient {
        host: "127.0.0.1".into(),
        port,
        token: token.clone(),
    };
    let preview_invalids = [
        json!({ "prompt": "hi", "humanize_mode": "bogus" }),
        json!({ "prompt": "hi", "typing_preset": "warp_speed" }),
        json!({ "prompt": "hi", "drive_output": "maybe" }),
        json!({ "prompt": "hi", "humanize_mode": 123 }),
    ];
    for body in preview_invalids {
        let err = client.post("/api/preview_humanize", &body).unwrap_err().to_string();
        assert!(err.contains("HTTP 400"), "expected HTTP 400 for {body}, got: {err}");
    }

    let followup_invalids = [
        json!({ "conv_id": "missing", "prompt": "hi", "humanize_mode": "invalid_mode" }),
        json!({ "conv_id": "missing", "prompt": "hi", "drive_output": "invalid_drive" }),
        json!({ "conv_id": "missing", "prompt": "hi", "drive_output": true }),
    ];
    for body in followup_invalids {
        let err = client.post("/api/followup", &body).unwrap_err().to_string();
        assert!(err.contains("HTTP 400"), "expected HTTP 400 for {body}, got: {err}");
    }

    let policy_err = client
        .post("/api/policy", &json!({ "conv_id": "missing", "keep_context": true, "auto_delete_on_collect": "yes" }))
        .unwrap_err()
        .to_string();
    assert!(policy_err.contains("HTTP 400") && policy_err.contains("expected boolean"), "got: {policy_err}");

    let delete_err = client
        .post("/api/delete", &json!({ "conv_id": "missing", "force": "yes" }))
        .unwrap_err()
        .to_string();
    assert!(delete_err.contains("HTTP 400") && delete_err.contains("expected boolean"), "got: {delete_err}");

    srv.stop();
    sched.stop();
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn wait_reports_actual_elapsed_and_list_paginates_default_20() {
    let dir = std::env::temp_dir().join(format!("gwm-wait-page-{}", uuid::Uuid::new_v4().simple()));
    let cfg = AppConfig::load_or_create(Some(dir.clone())).unwrap();
    let store = AppStore::new(cfg.clone(), "mock").unwrap();
    let driver = Arc::new(MockBrowserDriver::default());
    let sched = Scheduler::new(store.clone(), driver);
    sched.start();
    let token = "wait-page-token".to_string();
    let srv = BridgeHttpServer::start(sched.clone(), "127.0.0.1", 0, token.clone()).unwrap();
    let port = srv.port();
    let client = BridgeClient {
        host: "127.0.0.1".into(),
        port,
        token,
    };

    // Submit 25 tasks quickly (no wait) and verify default list limit is 20.
    for i in 0..25 {
        client
            .post(
                "/api/subtasks",
                &json!({
                    "title": format!("t{i}"),
                    "prompt": format!("reply ok {i}"),
                    "wait": false
                }),
            )
            .unwrap();
    }
    let list_resp = client.get("/api/conversations").unwrap();
    assert_eq!(list_resp["total"], 25);
    assert_eq!(list_resp["returned"], 20);
    assert_eq!(list_resp["limit"], 20);
    assert_eq!(list_resp["truncated"], true);

    // Wait on a fast mock conversation with timeout_secs=55 and confirm waited_timeout_secs is NOT echoed as 55.
    let sub = client
        .post(
            "/api/subtasks",
            &json!({
                "title": "fast wait check",
                "prompt": "quick hello",
                "wait": true,
                "wait_timeout_secs": 55
            }),
        )
        .unwrap();
    assert_eq!(sub["completed"], true);
    assert_eq!(sub["timeout_cap_secs"], 55);
    assert!(
        sub["waited_timeout_secs"].as_u64().unwrap_or(99) < 10,
        "expected actual elapsed seconds < 10, got: {sub}"
    );
    assert!(sub["waited_secs"].as_f64().is_some());

    // Compact JSON state.json should contain zero pretty-print indentation newlines.
    let state_raw = fs::read_to_string(AppConfig::state_path(&cfg.data_dir)).unwrap();
    assert!(!state_raw.contains("\n  \""), "state.json should be compact JSON");

    srv.stop();
    sched.stop();
    let _ = fs::remove_dir_all(dir);
}

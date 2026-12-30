use gemini_web_mcp::config::{AppConfig, DriveConfig, HumanizeMode, TypingPreset};
use gemini_web_mcp::drive::DriveCollector;
use gemini_web_mcp::humanizer::humanize_prompt;
use gemini_web_mcp::models::DriveOutputMode;
use gemini_web_mcp::typing::{build_typing_plan, reconstruct_text, TypingStep};

#[test]
fn typing_plan_reconstructs_exact_mixed_cjk_english_code_multiline() {
    let input = "你好，世界！\nPlease review this Rust snippet:\n```rust\nfn add(a: i32, b: i32) -> i32 { a + b }\n```\n总结一下边界情况，谢谢。";
    let mut profile = TypingPreset::Natural.profile();
    // Crank typo probability slightly inside safe bounds to ensure typo+backspace path is exercised!
    profile.typo_prob = 0.08;

    let mut saw_typo = false;
    let mut saw_ime = false;
    let mut saw_newline = false;
    for seed in 1..=20u64 {
        let plan = build_typing_plan(input, &profile, seed);
        let rebuilt = reconstruct_text(&plan.steps);
        assert_eq!(rebuilt, input, "seed={seed} corrupted final typed text");
        if plan.telemetry.typo_corrections > 0 {
            saw_typo = true;
        }
        if plan.telemetry.ime_chunks > 0 {
            saw_ime = true;
        }
        if plan
            .steps
            .iter()
            .any(|s| matches!(s, TypingStep::NewLineShiftEnter { .. }))
        {
            saw_newline = true;
        }
        // Verify pointer path bounds & length
        assert!(plan.telemetry.pointer_path.len() >= 5);
        for &(x, y) in &plan.telemetry.pointer_path {
            assert!((0.0..=1.0).contains(&x), "pointer x out of range: {x}");
            assert!((0.0..=1.0).contains(&y), "pointer y out of range: {y}");
        }
        // Ensure final action is Submit preceded by PreSubmitPause
        assert_eq!(plan.steps.last(), Some(&TypingStep::Submit));
        assert!(matches!(
            plan.steps.get(plan.steps.len() - 2),
            Some(TypingStep::PreSubmitPause { .. })
        ));
    }
    assert!(saw_typo, "expected at least one reversible typo across 20 seeds");
    assert!(saw_ime, "expected CJK IME composition chunks");
    assert!(saw_newline, "expected Shift+Enter newline steps");
}

#[test]
fn typing_plan_never_injects_typos_inside_fenced_code_blocks() {
    let input = "```rust\nlet alpha_beta_gamma = compute_something_very_long(12345);\n```";
    let mut profile = TypingPreset::Natural.profile();
    profile.typo_prob = 0.08;
    for seed in 1..=15u64 {
        let plan = build_typing_plan(input, &profile, seed);
        assert_eq!(
            plan.telemetry.typo_corrections, 0,
            "should not inject typo inside code fence (seed={seed})"
        );
        assert_eq!(reconstruct_text(&plan.steps), input);
    }
}

#[test]
fn typing_plan_handles_empty_and_crlf() {
    let profile = TypingPreset::Careful.profile();
    let empty_plan = build_typing_plan("", &profile, 9);
    assert_eq!(reconstruct_text(&empty_plan.steps), "");
    assert_eq!(empty_plan.steps.last(), Some(&TypingStep::Submit));

    let crlf_plan = build_typing_plan("line1\r\nline2\rline3", &profile, 10);
    assert_eq!(reconstruct_text(&crlf_plan.steps), "line1\nline2\nline3");
}

#[test]
fn humanizer_preserves_code_and_urls_and_removes_robotic_markers() {
    let raw = r#"<task>
### TASK:
================
- Analyze https://example.com/api/v1?foo=bar&baz=1
- Keep `exact_token_name` intact

```python
def f(x):
    return x * 2  # ### NOT A HEADER
```
CONSTRAINTS: Do not omit edge cases.
</task>"#;
    let drive_cfg = DriveConfig::default();

    let h_none = humanize_prompt(raw, HumanizeMode::None, DriveOutputMode::Off, &drive_cfg, "t1", None, None, 1);
    assert_eq!(h_none.output, raw.trim());

    let h_light = humanize_prompt(raw, HumanizeMode::Light, DriveOutputMode::Off, &drive_cfg, "t1", None, None, 2);
    assert!(!h_light.output.contains("<task>"));
    assert!(!h_light.output.contains("================"));
    assert!(h_light.output.contains("https://example.com/api/v1?foo=bar&baz=1"));
    assert!(h_light.output.contains("`exact_token_name`"));
    assert!(h_light.output.contains("def f(x):\n    return x * 2  # ### NOT A HEADER"));

    let h_nat = humanize_prompt(raw, HumanizeMode::Natural, DriveOutputMode::Off, &drive_cfg, "t1", None, None, 3);
    assert!(h_nat.output.contains("https://example.com/api/v1?foo=bar&baz=1"));
    assert!(h_nat.output.contains("`exact_token_name`"));
    assert!(h_nat.output.contains("def f(x):\n    return x * 2  # ### NOT A HEADER"));
    assert!(!h_nat.changes_applied.is_empty());
}

#[test]
fn humanizer_drive_injection_respects_modes() {
    let cfg = DriveConfig {
        auto_threshold_chars: 80,
        ..DriveConfig::default()
    };

    let short = "Summarize this short note.";
    let off = humanize_prompt(short, HumanizeMode::Light, DriveOutputMode::Off, &cfg, "s1", None, None, 1);
    assert!(!off.drive_injected);

    let force = humanize_prompt(short, HumanizeMode::Light, DriveOutputMode::Force, &cfg, "s2", None, Some("folderABC123456"), 1);
    assert!(force.drive_injected);
    assert_eq!(force.drive_artifact_tag.as_deref(), Some("GWM-s2"));
    assert!(force.output.contains("folderABC123456"));

    let zh_auto = humanize_prompt("请输出一份完整的万字架构分析报告，并导出到谷歌云", HumanizeMode::Light, DriveOutputMode::Auto, &cfg, "s3", None, None, 1);
    assert!(zh_auto.drive_injected);
    assert!(zh_auto.output.contains("GWM-s3"));
    assert!(zh_auto.output.contains("Google 云端硬盘"));
}

#[test]
fn config_sanitize_clamps_invalid_bounds() {
    let mut cfg = AppConfig {
        max_concurrency: 999,
        launch_stagger_ms: (5000, 100),
        ..AppConfig::default()
    };
    cfg.typing_profile.base_cpm = 5;
    cfg.typing_profile.typo_prob = 0.99;
    cfg.typing_profile.ime_chunk_chars = (6, 2);
    cfg.typing_profile.punctuation_pause_ms = (500, 100);
    cfg.sanitize();

    assert_eq!(cfg.max_concurrency, 12);
    assert_eq!(cfg.default_wait_timeout_secs, 240);
    assert_eq!(cfg.max_sync_wait_secs, 300);
    assert_eq!(cfg.typing_profile.base_cpm, 60);
    assert!((cfg.typing_profile.typo_prob - 0.08).abs() < 1e-6);
    assert_eq!(cfg.typing_profile.ime_chunk_chars, (6, 6));
    assert_eq!(cfg.typing_profile.punctuation_pause_ms, (500, 500));
    assert_eq!(cfg.launch_stagger_ms, (5000, 5000));
}

#[test]
fn drive_url_and_id_extraction_handles_variants() {
    assert_eq!(
        DriveCollector::extract_file_id("https://docs.google.com/document/d/1AbCdEfGhIjKlMnOpQrSt/edit?usp=sharing"),
        Some("1AbCdEfGhIjKlMnOpQrSt".into())
    );
    assert_eq!(
        DriveCollector::extract_file_id("https://drive.google.com/drive/folders/1FolderXYZ_0987654"),
        Some("1FolderXYZ_0987654".into())
    );
    assert_eq!(
        DriveCollector::extract_file_id("https://drive.google.com/open?id=1OpenFileId_12345"),
        Some("1OpenFileId_12345".into())
    );
    assert_eq!(
        DriveCollector::extract_file_id("1RawDriveFileId_999"),
        Some("1RawDriveFileId_999".into())
    );
    assert_eq!(DriveCollector::extract_file_id("short"), None);
    let urls = DriveCollector::find_drive_urls("See https://docs.google.com/document/d/1AbCdEfGhIj/edit and https://drive.google.com/file/d/2ZyXwVuTsRq/view.");
    assert_eq!(urls.len(), 2);
    assert_eq!(DriveCollector::extract_file_id("--flag-like-id-123"), None);
}

#[test]
fn drive_proxy_config_validation_and_subprocess_env() {
    let mut cfg = AppConfig::default();
    assert!(cfg.drive.proxy.is_none());

    cfg.apply_patch(&serde_json::json!({
        "drive": { "proxy": "http://127.0.0.1:8086" }
    }))
    .unwrap();
    assert_eq!(cfg.drive.proxy.as_deref(), Some("http://127.0.0.1:8086"));

    let collector = DriveCollector::new(cfg.drive.clone());
    let envs = collector.proxy_env_entries();
    assert!(envs.contains(&("HTTPS_PROXY", "http://127.0.0.1:8086".to_string())));
    assert!(envs.contains(&("https_proxy", "http://127.0.0.1:8086".to_string())));
    assert!(envs.contains(&("HTTP_PROXY", "http://127.0.0.1:8086".to_string())));
    assert!(envs.contains(&("NO_PROXY", "127.0.0.1,localhost,::1".to_string())));

    assert!(cfg
        .apply_patch(&serde_json::json!({ "drive": { "proxy": "ftp://127.0.0.1:21" } }))
        .is_err());

    cfg.apply_patch(&serde_json::json!({ "drive": { "proxy": "" } }))
        .unwrap();
    assert!(cfg.drive.proxy.is_none());
    assert!(DriveCollector::new(cfg.drive.clone()).proxy_env_entries().is_empty());

    cfg.drive.proxy = Some("not-a-url".into());
    cfg.sanitize();
    assert!(cfg.drive.proxy.is_none());
}

#[test]
fn config_sanitize_handles_nan_non_loopback_and_bad_url() {
    let mut cfg = AppConfig {
        bridge_host: "0.0.0.0".into(),
        gemini_base_url: "javascript:alert(1)".into(),
        ..AppConfig::default()
    };
    cfg.typing_profile.typo_prob = f64::NAN;
    cfg.typing_profile.jitter_ratio = f64::INFINITY;
    cfg.typing_profile.thinking_pause_prob = f64::NAN;
    cfg.drive.poll_interval_secs = 0;
    cfg.drive.poll_max_attempts = 999;
    cfg.sanitize();

    assert_eq!(cfg.bridge_host, "127.0.0.1");
    assert_eq!(cfg.gemini_base_url, "https://gemini.google.com/app");
    assert!(cfg.typing_profile.typo_prob.is_finite());
    assert!(cfg.typing_profile.jitter_ratio.is_finite());
    assert!(cfg.typing_profile.thinking_pause_prob.is_finite());
    assert_eq!(cfg.drive.poll_interval_secs, 1);
    assert_eq!(cfg.drive.poll_max_attempts, 60);

    assert!(cfg.apply_patch(&serde_json::json!({ "bridge_host": "0.0.0.0" })).is_err());
    assert!(cfg.apply_patch(&serde_json::json!({ "gemini_base_url": "file:///etc/passwd" })).is_err());
    assert!(cfg.apply_patch(&serde_json::json!({ "typo_prob": "bad" })).is_err());
}

#[test]
fn humanizer_case_insensitive_xml_and_bullets_with_inline_code() {
    let raw = "<TASK id=\"1\">\nTASK: Check items\n- 对比方案A和B\n- 检查 `src/main.rs` 边界\n- 给出最终结论\n</TASK>";
    let h = humanize_prompt(
        raw,
        HumanizeMode::Natural,
        DriveOutputMode::Off,
        &DriveConfig::default(),
        "t2",
        None,
        None,
        42,
    );
    assert!(!h.output.contains("<TASK"));
    assert!(!h.output.contains("TASK:"));
    assert!(h.output.contains("`src/main.rs`"));
    assert!(!h.output.contains("\n- 检查"), "bullet with inline code should still convert to prose: {}", h.output);
    assert!(h.output.contains("最后给出最终结论"));
}

#[test]
fn humanizer_localizes_ascii_label_prefixes_for_chinese_and_keeps_english() {
    let drive_cfg = DriveConfig::default();
    let zh_cases = [
        ("CONSTRAINTS: 不要省略错误处理。", "注意：不要省略错误处理。", "Keep in mind:"),
        ("OUTPUT_FORMAT: 请用表格返回。", "输出方式希望是：请用表格返回。", "Please format"),
        ("EXPECTED_OUTPUT: 只要核心结论。", "希望结果格式为：只要核心结论。", "I'd like"),
        ("REQUIREMENTS: 补充边界测试说明。", "具体希望：补充边界测试说明。", "What I need:"),
        ("CONSTRAINTS: 别省略。", "注意：别省略。", "Keep in mind:"),
        ("OUTPUT_FORMAT: 用表格", "输出方式希望是：用表格", "Please format"),
        ("OUTPUT: 只要结论。", "输出：只要结论。", "Output:"),
    ];
    for (raw, expected_zh, forbidden_en) in zh_cases {
        let h = humanize_prompt(raw, HumanizeMode::Light, DriveOutputMode::Off, &drive_cfg, "zh1", None, None, 7);
        assert_eq!(h.output, expected_zh, "input={raw}");
        assert!(!h.output.contains(forbidden_en), "English leaked into zh output: {}", h.output);
    }

    let standalone_en = humanize_prompt("CONSTRAINTS:\nDo not omit tests.", HumanizeMode::Light, DriveOutputMode::Off, &drive_cfg, "en0", None, None, 7);
    assert_eq!(standalone_en.output, "Keep in mind:\nDo not omit tests.");

    let mixed_en = humanize_prompt(
        r#"CONSTRAINTS: keep "你好" unchanged in output."#,
        HumanizeMode::Light,
        DriveOutputMode::Off,
        &drive_cfg,
        "en2",
        None,
        None,
        7,
    );
    assert!(mixed_en.output.starts_with("Keep in mind: "), "got: {}", mixed_en.output);

    let en = humanize_prompt(
        "CONSTRAINTS: Do not omit error handling.\nOUTPUT_FORMAT: Markdown table.",
        HumanizeMode::Light,
        DriveOutputMode::Off,
        &drive_cfg,
        "en1",
        None,
        None,
        7,
    );
    assert!(en.output.contains("Keep in mind: Do not omit error handling."));
    assert!(en.output.contains("Please format the result as: Markdown table."));
}

#[test]
fn bridge_js_probe_and_poll_require_auth_markers_beyond_guest_composer() {
    let ov = gemini_web_mcp::config::SelectorOverrides::default();
    let probe = gemini_web_mcp::bridge_js::js_probe_dom(&ov, None);
    let poll = gemini_web_mcp::bridge_js::js_poll_response(&ov);
    assert!(probe.contains("findSignInControl()"));
    assert!(probe.contains("findGuestBanner()"));
    assert!(probe.contains("findAccountControl()"));
    assert!(probe.contains("&& !!accountCtrl"));
    assert!(probe.contains("composer_empty"));
    assert!(!probe.contains("signInBtn && !inp"));
    assert!(!probe.contains("'a.gb_B[aria-label]'"));
    assert!(poll.contains("findGuestBanner()"));

    // Execute generated JS in Node.js against realistic guest vs signed-in DOM stubs.
    let node_ok = std::process::Command::new("node")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !node_ok {
        eprintln!("skipping Node.js execution check (node not found)");
        return;
    }

    let harness = format!(
        r#"
function runScenario(name, url, elements) {{
  function matchSimple(el, sel) {{
    sel = sel.trim();
    if (!sel) return false;
    if (sel.endsWith(' *')) {{
      const anc = sel.slice(0, -2).trim();
      return el.ancestors.some(a => matchSimple(a, anc));
    }}
    if (sel === 'a' || sel === 'button' || sel === 'textarea' || sel === 'img') {{
      return el.tag === sel;
    }}
    if (sel === 'button.send-button') return el.tag === 'button' && el.classes.includes('send-button');
    if (sel === 'div.ql-editor[contenteditable="true"]') return el.tag === 'div' && el.classes.includes('ql-editor') && el.attrs['contenteditable'] === 'true';
    if (sel === 'a.gb_B[aria-label]') return el.tag === 'a' && el.classes.includes('gb_B') && !!el.attrs['aria-label'];
    if (sel === '[data-test-id*="conversation"]') return (el.attrs['data-test-id'] || '').toLowerCase().includes('conversation');
    if (sel === 'a[href*="/app/"]') return el.tag === 'a' && (el.attrs['href'] || '').includes('/app/');
    if (sel === 'model-response' || sel === 'user-query' || sel === 'nav' || sel === 'aside' || sel === 'bard-sidenav' || sel === 'header') {{
      return el.tag === sel;
    }}
    const attrM = sel.match(/^([a-z0-9-]+)?\[([a-z0-9-]+)(\*=|=)"([^"]+)"(\s+i)?\]$/i);
    if (attrM) {{
      if (attrM[1] && el.tag !== attrM[1].toLowerCase()) return false;
      const val = String(el.attrs[attrM[2]] || '');
      const needle = attrM[4];
      const ci = !!attrM[5];
      const hay = ci ? val.toLowerCase() : val;
      const nd = ci ? needle.toLowerCase() : needle;
      return attrM[3] === '*=' ? hay.includes(nd) : hay === nd;
    }}
    if (sel === '.guest-banner' || sel === '.signin-banner') return el.classes.includes(sel.slice(1));
    return false;
  }}
  function makeEl(spec) {{
    const el = {{
      tag: (spec.tag || 'div').toLowerCase(),
      classes: spec.classes || [],
      attrs: spec.attrs || {{}},
      innerText: spec.text || '',
      textContent: spec.text || '',
      value: spec.value || '',
      children: {{ length: spec.childCount || 0 }},
      ancestors: [],
      getAttribute(k) {{ return Object.prototype.hasOwnProperty.call(this.attrs, k) ? this.attrs[k] : null; }},
      getBoundingClientRect() {{ return spec.hidden ? {{ width: 0, height: 0 }} : {{ width: 40, height: 24 }}; }},
      closest(sels) {{
        const parts = sels.split(',').map(x => x.trim());
        for (const p of parts) {{
          if (matchSimple(this, p)) return this;
          for (const a of this.ancestors) {{ if (matchSimple(a, p)) return a; }}
        }}
        return null;
      }}
    }};
    el.tagName = el.tag.toUpperCase();
    return el;
  }}
  const all = elements.map(makeEl);
  elements.forEach((spec, idx) => {{
    if (spec.parentIdx !== undefined) {{
      const p = all[spec.parentIdx];
      all[idx].ancestors = [p, ...p.ancestors];
    }}
  }});
  global.location = {{ href: url }};
  global.window = {{ getComputedStyle: () => ({{ visibility: 'visible', display: 'block', opacity: '1' }}) }};
  global.getComputedStyle = global.window.getComputedStyle;
  global.document = {{
    title: 'Gemini',
    body: {{ cloneNode: () => ({{ querySelectorAll: () => [], innerText: '' }}) }},
    querySelectorAll(sel) {{
      return sel.split(',').flatMap(part => all.filter(el => matchSimple(el, part)));
    }},
    querySelector(sel) {{ return this.querySelectorAll(sel)[0] || null; }}
  }};
  const probeRes = JSON.parse(eval({probe_js_lit}));
  const pollRes = JSON.parse(eval({poll_js_lit}));
  return {{ name, probeRes, pollRes }};
}}

const assert = require('assert');

// 1. Guest session with composer + Google Apps gb_B + sign-in button + broad sidebar wrapper & leaf banner.
const guest = runScenario('guest', 'https://gemini.google.com/app', [
  {{ tag: 'aside', childCount: 1 }},
  {{ tag: 'div', parentIdx: 0, childCount: 1, text: '发起新对话 智能体 登录即可保存活动记录 企业版 设置 登录 下载应用' }},
  {{ tag: 'div', parentIdx: 1, childCount: 0, text: '登录即可保存活动记录' }},
  {{ tag: 'a', classes: ['gb_B'], attrs: {{ 'aria-label': 'Google 应用' }}, text: '' }},
  {{ tag: 'button', attrs: {{ 'aria-label': '登录' }}, text: '登录' }},
  {{ tag: 'div', classes: ['ql-editor'], attrs: {{ contenteditable: 'true' }}, text: '' }},
]);
assert.strictEqual(guest.probeRes.logged_in, false, 'guest must not be logged_in');
assert.strictEqual(guest.probeRes.login_wall, true, 'guest must trip login_wall');
assert.strictEqual(guest.probeRes.matched_selectors.account, null, 'Google Apps gb_B must not match account');
assert.strictEqual(guest.probeRes.matched_selectors.guest_banner, '登录即可保存活动记录', 'must select shortest leaf guest banner');
assert.strictEqual(guest.probeRes.send_found, false);
assert.strictEqual(guest.probeRes.matched_selectors.composer_empty, true);
assert.strictEqual(guest.pollRes.login_wall, true, 'poll must report guest login_wall');

// 2. Guest session with ONLY guest banner (no sign-in button) must still trip poll login_wall.
const bannerOnly = runScenario('bannerOnly', 'https://gemini.google.com/app', [
  {{ tag: 'nav', childCount: 1 }},
  {{ tag: 'div', parentIdx: 0, childCount: 0, text: 'Sign in to save your activity' }},
  {{ tag: 'div', classes: ['ql-editor'], attrs: {{ contenteditable: 'true' }}, text: '' }},
]);
assert.strictEqual(bannerOnly.probeRes.login_wall, true);
assert.strictEqual(bannerOnly.pollRes.login_wall, true);

// 3. Signed-in session with sidebar chat titled "登录", "发送到文档" button, and empty composer.
const signedIn = runScenario('signedIn', 'https://gemini.google.com/app/abcdef1234', [
  {{ tag: 'a', attrs: {{ href: 'https://gemini.google.com/app/111222333', 'data-test-id': 'conversation' }}, text: '登录' }},
  {{ tag: 'a', attrs: {{ 'aria-label': 'Google Account: Test User (test@example.com)' }}, text: '' }},
  {{ tag: 'div', classes: ['ql-editor'], attrs: {{ contenteditable: 'true' }}, text: '' }},
  {{ tag: 'button', attrs: {{ 'aria-label': '发送到文档' }}, text: '发送到文档' }},
  {{ tag: 'button', attrs: {{ 'aria-label': 'Send feedback' }}, text: 'Send feedback' }},
]);
assert.strictEqual(signedIn.probeRes.logged_in, true, JSON.stringify(signedIn.probeRes));
assert.strictEqual(signedIn.probeRes.login_wall, false);
assert.strictEqual(signedIn.probeRes.matched_selectors.sign_in, null, 'sidebar chat titled 登录 must not match sign_in');
assert.strictEqual(signedIn.probeRes.send_found, false, 'Send to Docs / feedback must not match send button');
assert.strictEqual(signedIn.pollRes.login_wall, false);

// 4. Signed-in with feedback button BEFORE real send button must still find the real send button.
const withSend = runScenario('withSend', 'https://gemini.google.com/app/abcdef1234', [
  {{ tag: 'a', attrs: {{ 'aria-label': 'Google Account: Test User' }}, text: '' }},
  {{ tag: 'div', classes: ['ql-editor'], attrs: {{ contenteditable: 'true' }}, text: 'hello' }},
  {{ tag: 'button', attrs: {{ 'aria-label': 'Send feedback' }}, text: 'Send feedback' }},
  {{ tag: 'button', attrs: {{ 'aria-label': 'Send message' }}, classes: ['send-button'], text: '' }},
]);
assert.strictEqual(withSend.probeRes.send_found, true);
assert.strictEqual(withSend.probeRes.matched_selectors.composer_empty, false);
"#,
        probe_js_lit = serde_json::to_string(&probe).unwrap(),
        poll_js_lit = serde_json::to_string(&poll).unwrap(),
    );

    use std::io::Write;
    let mut child = std::process::Command::new("node")
        .arg("-")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn node to run bridge_js DOM tests");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(harness.as_bytes())
        .expect("write harness to node stdin");
    let out = child.wait_with_output().expect("wait for node");
    assert!(
        out.status.success(),
        "node bridge_js DOM test failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn bridge_js_task_vs_agent_mode_and_delete_option_execute_cleanly() {
    use gemini_web_mcp::bridge_js::{js_click_delete_option, js_probe_dom, js_switch_mode};
    use gemini_web_mcp::config::SelectorOverrides;
    use gemini_web_mcp::models::TaskMode;
    use std::io::Write;

    let ov = SelectorOverrides::default();
    let task_js = js_switch_mode(&ov, &TaskMode::Task);
    let agent_js = js_switch_mode(&ov, &TaskMode::Agent);
    let probe_js = js_probe_dom(&ov, None);
    let del_opt_js = js_click_delete_option();

    assert_eq!(TaskMode::parse("task"), TaskMode::Task);
    assert_eq!(TaskMode::parse("任务模式"), TaskMode::Task);
    assert_eq!(TaskMode::parse("agent"), TaskMode::Agent);
    assert_eq!(TaskMode::parse("智能体"), TaskMode::Agent);

    let harness = format!(
        r#"
const assert = require('assert');
function setupDom(elements, url = 'https://gemini.google.com/app') {{
  function matchPart(el, raw) {{
    const p = raw.trim();
    if (!p) return false;
    const attrM = p.match(/^([a-z0-9-]+)?\[([a-z0-9-]+)(\*=|\$=|=)"([^"]+)"(\s+i)?\]$/i);
    if (attrM) {{
      if (attrM[1] && el.tag !== attrM[1].toLowerCase()) return false;
      const val = String(el.attrs[attrM[2]] || '');
      const needle = attrM[4];
      const hay = attrM[5] ? val.toLowerCase() : val;
      const nd = attrM[5] ? needle.toLowerCase() : needle;
      if (attrM[3] === '*=') return hay.includes(nd);
      if (attrM[3] === '$=') return hay.endsWith(nd);
      return hay === nd;
    }}
    if (p.includes(' ')) {{
      const toks = p.split(/\s+/);
      const last = toks[toks.length - 1];
      if (!matchPart(el, last)) return false;
      let cur = el.ancestors;
      for (let i = toks.length - 2; i >= 0; i--) {{
        const idx = cur.findIndex(a => matchPart(a, toks[i]));
        if (idx === -1) return false;
        cur = cur.slice(idx + 1);
      }}
      return true;
    }}
    if (p === 'div.ql-editor[contenteditable="true"]') return el.tag === 'div' && el.classes.includes('ql-editor') && el.attrs['contenteditable'] === 'true';
    if (p === '[data-test-id]') return Object.prototype.hasOwnProperty.call(el.attrs, 'data-test-id');
    if (p === '[data-test-id*="conversation"]') return (el.attrs['data-test-id'] || '').toLowerCase().includes('conversation');
    if (p === '[role="menuitem"]') return el.attrs['role'] === 'menuitem';
    if (p === '.cdk-overlay-pane') return el.classes.includes('cdk-overlay-pane');
    if (p === 'mat-menu-panel' || p === 'mat-menu-item' || p === 'mat-button-toggle' || p === 'mat-list-item' || p === 'side-nav-action-button' || p === 'rich-textarea' || p === 'model-response' || p === 'user-query' || p === 'nav' || p === 'aside' || p === 'bard-sidenav' || p === 'a' || p === 'button' || p === 'span' || p === 'div') return el.tag === p;
    return false;
  }}
  const clicked = [];
  const all = elements.map((s, idx) => {{
    const el = {{
      id: s.id || idx,
      tag: (s.tag || 'div').toLowerCase(),
      classes: s.classes || [],
      attrs: s.attrs || {{}},
      innerText: s.text || '',
      textContent: s.text || '',
      className: (s.classes || []).join(' '),
      children: {{ length: s.childCount || 0 }},
      disabled: !!s.disabled,
      ancestors: [],
      parentElement: null,
      getAttribute(k) {{ return Object.prototype.hasOwnProperty.call(this.attrs, k) ? this.attrs[k] : null; }},
      getBoundingClientRect() {{ return {{ left: 10, top: 10, width: 60, height: 28 }}; }},
      scrollIntoView() {{}},
      focus() {{}},
      dispatchEvent() {{ return true; }},
      click() {{
        clicked.push(this.id);
        if (s.onClick) s.onClick(this);
      }},
      closest(sel) {{
        for (const part of sel.split(',')) {{
          if (matchPart(this, part)) return this;
          for (const a of this.ancestors) {{ if (matchPart(a, part)) return a; }}
        }}
        return null;
      }}
    }};
    el.tagName = el.tag.toUpperCase();
    return el;
  }});
  elements.forEach((s, i) => {{
    if (s.parentIdx !== undefined) {{
      const p = all[s.parentIdx];
      all[i].parentElement = p;
      all[i].ancestors = [p, ...p.ancestors];
    }}
  }});
  global.location = {{ href: url, pathname: new URL(url).pathname }};
  global.window = {{ getComputedStyle: () => ({{ visibility: 'visible', display: 'block', opacity: '1' }}) }};
  global.getComputedStyle = global.window.getComputedStyle;
  global.PointerEvent = class {{ constructor(t, o) {{ this.type = t; Object.assign(this, o); }} }};
  global.MouseEvent = class {{ constructor(t, o) {{ this.type = t; Object.assign(this, o); }} }};
  global.document = {{
    title: 'Google Gemini',
    body: {{ cloneNode: () => ({{ querySelectorAll: () => [], innerText: '' }}) }},
    querySelectorAll(sel) {{
      return sel.split(',').flatMap(part => all.filter(el => matchPart(el, part)));
    }},
    querySelector(sel) {{ return this.querySelectorAll(sel)[0] || null; }}
  }};
  return {{ clicked, all }};
}}

const baseEls = () => [
  {{ id: 'sidebar-agent', tag: 'a', attrs: {{ href: '/agent', 'aria-label': 'Agent' }}, text: 'Agent 新' }},
  {{ id: 'account', tag: 'a', attrs: {{ href: 'https://accounts.google.com/SignOutOptions?hl=zh' }}, text: '' }},
  {{ id: 'composer', tag: 'div', classes: ['ql-editor'], attrs: {{ contenteditable: 'true', 'data-placeholder': '问问 Gemini' }}, text: '' }},
  {{ id: 'upload-btn', tag: 'button', attrs: {{ 'aria-label': '上传和工具' }}, text: '+' }},
  {{ id: 'bard-mode', tag: 'button', attrs: {{ 'data-test-id': 'bard-mode-menu-button' }}, text: '氦 高' }},
  {{ id: 'chat-wrap', tag: 'gem-segmented-button', childCount: 1 }},
  {{ id: 'chat-btn', parentIdx: 5, tag: 'button', classes: ['gem-segmented-button-action'], attrs: {{ 'aria-pressed': 'true' }}, text: '对话' }},
  {{ id: 'task-wrap', tag: 'gem-segmented-button', childCount: 1 }},
  {{ id: 'task-btn', parentIdx: 7, tag: 'button', classes: ['gem-segmented-button-action'], attrs: {{ 'aria-pressed': 'false' }}, text: '任务', onClick(el) {{ el.attrs['aria-pressed'] = 'true'; }} }},
];

// 1. TaskMode::Task clicks composer "任务" toggle, NEVER sidebar "Agent".
const tDom = setupDom(baseEls());
const tRes = JSON.parse(eval({task_js_lit}));
assert.strictEqual(tRes.applied, true);
assert.strictEqual(tRes.verify_task, true);
assert.deepStrictEqual(tDom.clicked, ['task-btn']);
const probeAfter = JSON.parse(eval({probe_js_lit}));
assert.strictEqual(probeAfter.matched_selectors.task_toggle_active, true);
assert.strictEqual(probeAfter.matched_selectors.mode, 'button[data-test-id*="bard-mode" i]');
assert.strictEqual(probeAfter.matched_selectors.mode_text, '氦 高');

// 2. TaskMode::Agent clicks sidebar /agent link, NEVER composer "任务" toggle.
const aDom = setupDom(baseEls());
const aRes = JSON.parse(eval({agent_js_lit}));
assert.strictEqual(aRes.applied, true);
assert.deepStrictEqual(aDom.clicked, ['sidebar-agent']);

// 3. js_click_delete_option parses and clicks "删除" inside cdk-overlay-pane (regression for stray doubled braces).
const dDom = setupDom([
  {{ id: 'overlay', tag: 'div', classes: ['cdk-overlay-pane'], childCount: 1 }},
  {{ id: 'del-item', parentIdx: 0, tag: 'button', attrs: {{ role: 'menuitem' }}, text: '删除' }},
]);
const dRes = JSON.parse(eval({del_opt_js_lit}));
assert.strictEqual(dRes.ok, true);
assert.deepStrictEqual(dDom.clicked, ['del-item']);
"#,
        task_js_lit = serde_json::to_string(&task_js).unwrap(),
        agent_js_lit = serde_json::to_string(&agent_js).unwrap(),
        probe_js_lit = serde_json::to_string(&probe_js).unwrap(),
        del_opt_js_lit = serde_json::to_string(&del_opt_js).unwrap(),
    );

    let mut child = std::process::Command::new("node")
        .arg("-")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn node for task/agent/delete DOM tests");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(harness.as_bytes())
        .expect("write harness to node stdin");
    let out = child.wait_with_output().expect("wait for node");
    assert!(
        out.status.success(),
        "node task/agent/delete DOM test failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn webview_drive_export_plan_base64_save_and_js() {
    use gemini_web_mcp::bridge_js::{js_poll_drive_fetch, js_read_gdoc_fallback, js_start_drive_fetch};
    use gemini_web_mcp::drive::{
        build_webview_export_plan, decode_base64, save_webview_download, WebViewDriveDownload,
    };
    use std::io::Write;

    let doc_plan = build_webview_export_plan(
        "https://docs.google.com/document/d/1AbCdEfGhIjKlMnOpQr/edit?usp=sharing",
        Some("md"),
    )
    .unwrap();
    assert_eq!(doc_plan.file_id, "1AbCdEfGhIjKlMnOpQr");
    assert_eq!(doc_plan.ext, "md");
    assert!(doc_plan.origin_page_url.contains("docs.google.com/document/d/1AbCdEfGhIjKlMnOpQr/mobilebasic"));
    assert!(doc_plan.export_url.contains("export?format=md"));

    let sheet_plan = build_webview_export_plan(
        "https://docs.google.com/spreadsheets/d/1SheetIdAbCdEfGhIj/edit",
        Some("md"),
    )
    .unwrap();
    assert_eq!(sheet_plan.ext, "csv");
    assert!(sheet_plan.export_url.contains("export?format=csv"));

    let file_plan = build_webview_export_plan(
        "https://drive.google.com/file/d/1RawFileIdAbCdEfGh/view",
        None,
    )
    .unwrap();
    assert_eq!(file_plan.ext, "bin");
    assert!(
        file_plan
            .export_url
            .contains("drive.usercontent.google.com/download?id=1RawFileIdAbCdEfGh")
    );

    let decoded = decode_base64("SGVsbG8sIFdlYlZpZXcy\n").unwrap();
    assert_eq!(String::from_utf8(decoded).unwrap(), "Hello, WebView2");
    assert!(decode_base64("not!valid").is_err());

    let tmp_dir = std::env::temp_dir().join(format!("gwm_wv_drive_{}", uuid::Uuid::new_v4().simple()));
    let saved = save_webview_download(
        &WebViewDriveDownload {
            file_id: "1AbCdEfGhIjKlMnOpQr".into(),
            title: "测试导出报告".into(),
            mime_type: "text/markdown".into(),
            web_url: doc_plan.export_url.clone(),
            export_format: Some("md".into()),
            ext: "md".into(),
            bytes: b"# Report\nOK".to_vec(),
        },
        &tmp_dir,
    )
    .unwrap();
    assert!(saved.local_path.is_file());
    assert_eq!(saved.size_bytes, 11);
    assert_eq!(saved.sha256.len(), 64);
    let _ = std::fs::remove_dir_all(&tmp_dir);

    // Execute start/poll/fallback JS inside Node.js.
    let start_js = js_start_drive_fetch("req1", "https://docs.google.com/document/d/abc123456789/export?format=md");
    let poll_js = js_poll_drive_fetch("req1");
    let fb_js = js_read_gdoc_fallback();
    let harness = format!(
        r#"
const assert = require('assert');
global.btoa = s => Buffer.from(s, 'binary').toString('base64');
global.location = {{ href: 'https://docs.google.com/document/d/abc123456789/mobilebasic' }};
global.document = {{
  title: 'Architecture Spec - Google Docs',
  body: {{ innerText: 'Fallback body content' }},
  querySelector: () => ({{ innerText: 'Fallback doc text' }})
}};
global.fetch = async () => ({{
  ok: true,
  url: 'https://docs.google.com/document/d/abc123456789/export?format=md',
  headers: {{ get: k => k === 'content-type' ? 'text/markdown' : '' }},
  arrayBuffer: async () => new TextEncoder().encode('# Hello MD').buffer
}});
(async () => {{
  const started = JSON.parse(eval({start_lit}));
  assert.strictEqual(started.started, true);
  await new Promise(r => setTimeout(r, 20));
  const polled = JSON.parse(eval({poll_lit}));
  assert.strictEqual(polled.status, 'done');
  assert.strictEqual(polled.title, 'Architecture Spec');
  assert.strictEqual(Buffer.from(polled.base64, 'base64').toString('utf8'), '# Hello MD');
  assert.strictEqual(globalThis.__gwm_dl_req1, undefined, 'slot must be cleaned after poll');
  const fb = JSON.parse(eval({fb_lit}));
  assert.strictEqual(fb.ok, true);
  assert.strictEqual(fb.text, 'Fallback doc text');
}})().catch(e => {{ console.error(e); process.exit(1); }});
"#,
        start_lit = serde_json::to_string(&start_js).unwrap(),
        poll_lit = serde_json::to_string(&poll_js).unwrap(),
        fb_lit = serde_json::to_string(&fb_js).unwrap(),
    );
    let mut child = std::process::Command::new("node")
        .arg("-")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn node for webview drive fetch JS test");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(harness.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "node webview drive fetch test failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn encode_base64_mime_and_attach_js_tiers() {
    use gemini_web_mcp::bridge_js::{js_attach_file, js_count_attachments};
    use gemini_web_mcp::config::SelectorOverrides;
    use gemini_web_mcp::drive::{decode_base64, encode_base64, infer_mime_type};
    use std::io::Write;

    let sample = b"hello\x00\xff\xfe rust attachment \xe4\xb8\xad\xe6\x96\x87";
    let enc = encode_base64(sample);
    assert_eq!(decode_base64(&enc).unwrap(), sample);
    assert_eq!(infer_mime_type("shot.PNG"), "image/png");
    assert_eq!(infer_mime_type("report.md"), "text/markdown");
    assert_eq!(infer_mime_type("data.pdf"), "application/pdf");

    let ov = SelectorOverrides::default();
    let paste_js = js_attach_file(&ov, "pic.png", "image/png", &enc, "paste");
    let drop_js = js_attach_file(&ov, "doc.txt", "text/plain", &enc, "drop");
    let inp_js = js_attach_file(&ov, "doc.txt", "text/plain", &enc, "file_input");
    let cnt_js = js_count_attachments(&ov, Some("doc.txt"));

    let harness = format!(
        r#"
const assert = require('assert');
const events = [];
class FakeDT {{
  constructor() {{ this.items = {{ _list: [], add(f) {{ this._list.push(f); }} }}; }}
  get files() {{ return this.items._list; }}
}}
global.DataTransfer = FakeDT;
global.File = class {{ constructor(parts, name, opts) {{ this.parts = parts; this.name = name; this.type = opts.type; }} }};
global.ClipboardEvent = class {{ constructor(t, o) {{ this.type = t; this.clipboardData = o.clipboardData; }} }};
global.DragEvent = class {{ constructor(t, o) {{ this.type = t; this.dataTransfer = o.dataTransfer; }} }};
global.Event = class {{ constructor(t, o) {{ this.type = t; }} }};
global.atob = s => Buffer.from(s, 'base64').toString('binary');
global.window = {{ getComputedStyle: () => ({{ visibility: 'visible', display: 'block', opacity: '1' }}) }};
const editor = {{
  tagName: 'DIV',
  getAttribute(k) {{ return k === 'contenteditable' ? 'true' : null; }},
  getBoundingClientRect() {{ return {{ width: 120, height: 32 }}; }},
  focus() {{ events.push('focus'); }},
  closest() {{ return null; }},
  dispatchEvent(ev) {{ events.push('editor:' + ev.type + ':' + ((ev.clipboardData || ev.dataTransfer)?.files?.[0]?.name || '')); return true; }}
}};
const fileInput = {{
  tagName: 'INPUT',
  files: [],
  getAttribute() {{ return ''; }},
  closest() {{ return null; }},
  dispatchEvent(ev) {{ events.push('input:' + ev.type + ':' + (this.files[0]?.name || '')); return true; }}
}};
const chip = {{
  closest() {{ return null; }},
  getBoundingClientRect() {{ return {{ width: 40, height: 40 }}; }}
}};
global.document = {{
  querySelectorAll(sel) {{
    if (sel.includes('ql-editor')) return [editor];
    if (sel === 'input[type="file"]') return [fileInput];
    if (sel === 'uploader-file-preview') return [chip];
    return [];
  }}
}};

const r1 = JSON.parse(eval({paste_lit}));
assert.strictEqual(r1.ok, true);
assert.strictEqual(r1.method, 'clipboard_paste');
const r2 = JSON.parse(eval({drop_lit}));
assert.strictEqual(r2.ok, true);
assert.strictEqual(r2.method, 'drop_event');
const r3 = JSON.parse(eval({inp_lit}));
assert.strictEqual(r3.ok, true);
assert.strictEqual(r3.method, 'file_input');
const c = JSON.parse(eval({cnt_lit}));
assert.strictEqual(c.count, 1);
assert.ok(events.includes('editor:paste:pic.png'));
assert.ok(events.includes('editor:drop:doc.txt'));
assert.ok(events.includes('input:change:doc.txt'));
"#,
        paste_lit = serde_json::to_string(&paste_js).unwrap(),
        drop_lit = serde_json::to_string(&drop_js).unwrap(),
        inp_lit = serde_json::to_string(&inp_js).unwrap(),
        cnt_lit = serde_json::to_string(&cnt_js).unwrap(),
    );
    let mut child = std::process::Command::new("node")
        .arg("-")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn node for attach JS test");
    child.stdin.take().unwrap().write_all(harness.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "node attach JS test failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn drive_urls_anywhere_redirects_cjk_punct_and_paste_step() {
    use gemini_web_mcp::bridge_js::{js_poll_response, js_typing_step};
    use gemini_web_mcp::config::SelectorOverrides;
    use std::io::Write;

    let prose = "前文参考了https://docs.google.com/document/d/1DocAlpha12345/edit。接着看 [表](https://www.google.com/url?q=https%3A%2F%2Fdocs.google.com%2Fspreadsheets%2Fd%2F1SheetBeta67890%2Fedit%23gid%3D0&sa=D)，重复链接 https://docs.google.com/document/d/1DocAlpha12345/mobilebasic、还有目录 https://drive.google.com/drive/folders/1FolderGamma111）。";
    let found = DriveCollector::find_drive_urls(prose);
    assert_eq!(found.len(), 3, "found={found:?}");
    assert_eq!(found[0], "https://docs.google.com/document/d/1DocAlpha12345/edit");
    assert_eq!(
        found[1],
        "https://docs.google.com/spreadsheets/d/1SheetBeta67890/edit#gid=0"
    );
    assert_eq!(found[2], "https://drive.google.com/drive/folders/1FolderGamma111");
    assert!(DriveCollector::is_exportable_drive_url(&found[0]));
    assert!(DriveCollector::is_exportable_drive_url(&found[1]));
    assert!(!DriveCollector::is_exportable_drive_url(&found[2]));

    let merged = DriveCollector::merge_drive_urls(
        &[prose],
        &[
            "https://docs.google.com/document/d/1DomOnlyDoc9999/edit".to_string(),
            "https://docs.google.com/document/d/1DocAlpha12345/edit".to_string(),
        ],
    );
    assert_eq!(merged.len(), 4, "merged={merged:?}");
    assert_eq!(merged[0], "https://docs.google.com/document/d/1DomOnlyDoc9999/edit");

    let mut profile = TypingPreset::Natural.profile();
    profile.typo_prob = 0.2;
    let prompt = "参考 https://docs.google.com/document/d/1PasteUrlTest12/edit?usp=drive_link，然后总结";
    let plan = build_typing_plan(prompt, &profile, 7);
    assert_eq!(reconstruct_text(&plan.steps), prompt);
    assert!(
        plan.steps.iter().any(|s| matches!(
            s,
            TypingStep::PasteText { text, .. } if text == "https://docs.google.com/document/d/1PasteUrlTest12/edit?usp=drive_link"
        )),
        "expected atomic PasteText step for Google Docs URL"
    );

    let ov = SelectorOverrides::default();
    let poll_js = js_poll_response(&ov);
    let paste_step_js = js_typing_step(
        &ov,
        &TypingStep::PasteText {
            text: "https://docs.google.com/document/d/1PasteUrlTest12/edit".into(),
            delay_ms: 150,
        },
    );
    let harness = format!(
        r#"
const assert = require('assert');
global.location = {{ href: 'https://gemini.google.com/app/test123' }};
global.getComputedStyle = () => ({{ display: 'block', visibility: 'visible', opacity: '1' }});
global.window = {{ getComputedStyle: global.getComputedStyle }};
global.DataTransfer = class {{
  constructor() {{ this.map = new Map(); }}
  setData(k, v) {{ this.map.set(k, v); }}
  getData(k) {{ return this.map.get(k) || ''; }}
}};
global.ClipboardEvent = class {{
  constructor(type, init) {{ this.type = type; this.clipboardData = init.clipboardData; }}
}};
global.InputEvent = class {{ constructor(type, init) {{ this.type = type; this.init = init; }} }};
const anchor = {{
  nodeType: 1,
  matches: () => false,
  closest: () => null,
  getAttribute: (k) => k === 'href' ? 'https://www.google.com/url?q=https%3A%2F%2Fdocs.google.com%2Fdocument%2Fd%2F1AnchorDocAbcd1%2Fedit&sa=D' : null,
}};
const chip = {{
  nodeType: 1,
  matches: () => false,
  closest: () => null,
  getAttribute: (k) => k === 'data-url' ? 'https://drive.google.com/file/d/1ChipFileEfgh2/view' : null,
}};
const respNode = {{
  nodeType: 1,
  innerText: '已写入文档，点击标题打开（正文不含裸链接）。',
  textContent: '已写入文档，点击标题打开（正文不含裸链接）。',
  matches: () => false,
  closest: () => null,
  getAttribute: () => null,
  getBoundingClientRect: () => ({{ width: 300, height: 80 }}),
  querySelectorAll: (sel) => sel.includes('href') ? [anchor, chip] : [],
  shadowRoot: null,
}};
const editor = {{
  tagName: 'TEXTAREA',
  value: '',
  selectionStart: 0,
  selectionEnd: 0,
  focus() {{}},
  dispatchEvent(ev) {{
    if (ev.type === 'paste') {{
      this.value += ev.clipboardData.getData('text/plain');
    }}
  }},
  getBoundingClientRect: () => ({{ width: 300, height: 50 }}),
}};
global.document = {{
  activeElement: editor,
  body: {{ innerText: '', textContent: '', cloneNode: () => ({{ querySelectorAll: () => [], innerText: '', textContent: '' }}) }},
  querySelector: (sel) => sel.includes('textarea') ? editor : null,
  querySelectorAll: (sel) => sel.includes('model-response') ? [respNode] : (sel.includes('textarea') ? [editor] : []),
  execCommand: () => false,
}};
const polled = JSON.parse(eval({poll_lit}));
assert.deepStrictEqual(polled.drive_links, [
  'https://docs.google.com/document/d/1AnchorDocAbcd1/edit',
  'https://drive.google.com/file/d/1ChipFileEfgh2/view',
]);
const pasted = JSON.parse(eval({paste_lit}));
assert.strictEqual(pasted.ok, true);
assert.strictEqual(pasted.method, 'clipboard_paste');
assert.strictEqual(editor.value, 'https://docs.google.com/document/d/1PasteUrlTest12/edit');
"#,
        poll_lit = serde_json::to_string(&poll_js).unwrap(),
        paste_lit = serde_json::to_string(&paste_step_js).unwrap(),
    );
    let mut child = std::process::Command::new("node")
        .arg("-")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn node for drive DOM poll test");
    child.stdin.take().unwrap().write_all(harness.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "node drive DOM poll test failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn drive_link_first_delivery_missing_attachment_warning_and_pack_dir() {
    let cfg = DriveConfig {
        enabled: true,
        folder_name: "GeminiWebMCP-Outputs".into(),
        ..DriveConfig::default()
    };
    let h = humanize_prompt(
        "请给出完整的重构方案和代码实现",
        HumanizeMode::Light,
        DriveOutputMode::Auto,
        &cfg,
        "ref1",
        None,
        None,
        42,
    );
    assert!(h.drive_injected);
    assert!(h.output.contains("GWM-ref1"));
    assert!(h.output.contains("不要把大段正文或完整代码直接贴在对话框里"));

    let en = humanize_prompt(
        "Write the full implementation across multiple files",
        HumanizeMode::Light,
        DriveOutputMode::Auto,
        &cfg,
        "ref2",
        None,
        None,
        42,
    );
    assert!(en.drive_injected);
    assert!(en.output.contains("Do not paste the full body or large code blocks into chat"));

    assert!(
        gemini_web_mcp::humanizer::detect_missing_attachments_warning("请重构 src/main.rs 模块", false)
            .is_some()
    );
    assert!(
        gemini_web_mcp::humanizer::detect_missing_attachments_warning("请重构 src/main.rs 模块", true)
            .is_none()
    );
    assert!(
        gemini_web_mcp::humanizer::detect_missing_attachments_warning(
            "重构以下片段:\n```rust\nfn a(){}\n```",
            false
        )
        .is_none()
    );
    assert!(
        gemini_web_mcp::humanizer::detect_missing_attachments_warning(
            "请参考 https://docs.google.com/document/d/1abc/edit 重构",
            false
        )
        .is_none()
    );

    let root = std::env::temp_dir().join(format!("gwm-pack-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("target")).unwrap();
    std::fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(root.join("target/junk.rs"), "ignored").unwrap();
    let out = root.join("bundle.md");
    let (count, bytes, truncated) =
        gemini_web_mcp::drive::pack_dir_to_markdown(&root, &out, 64 * 1024).unwrap();
    assert_eq!(count, 1);
    assert!(bytes > 0);
    assert!(!truncated);
    let md = std::fs::read_to_string(&out).unwrap();
    assert!(md.contains("src/main.rs"));
    assert!(!md.contains("target/junk.rs"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn paste_preset_uses_atomic_paste_and_finishes_under_2s() {
    let long_prompt = "请帮我实现一个完整的 Rust 音频解码器。\n".repeat(70);
    assert!(long_prompt.chars().count() > 1400);
    let profile = TypingPreset::default().profile();
    assert_eq!(profile.preset, TypingPreset::Paste);
    let plan = build_typing_plan(&long_prompt, &profile, 42);
    assert_eq!(reconstruct_text(&plan.steps), long_prompt.replace("\r\n", "\n"));
    let paste_count = plan
        .steps
        .iter()
        .filter(|s| matches!(s, TypingStep::PasteText { .. }))
        .count();
    let char_count = plan
        .steps
        .iter()
        .filter(|s| matches!(s, TypingStep::InsertChar { .. }))
        .count();
    assert_eq!(paste_count, 1);
    assert_eq!(char_count, 0);
    assert!(
        plan.telemetry.estimated_duration_ms < 2_500,
        "expected fast paste plan <2.5s, got {}ms",
        plan.telemetry.estimated_duration_ms
    );
}

#[test]
fn sanitize_google_docs_text_restores_md_fences_and_strips_pua() {
    let raw = "说明文字\n\u{ec03}fn main() { println!(\"hi\"); }\u{ec02}\n\u{f0b7}要点A\u{e907}\n";
    let md = gemini_web_mcp::drive::sanitize_google_docs_text(raw, true);
    assert!(md.contains("```\nfn main() { println!(\"hi\"); }\n```"), "got: {md}");
    assert!(md.contains("- 要点A"), "got: {md}");
    assert!(!md.contains('\u{ec03}') && !md.contains('\u{ec02}') && !md.contains('\u{e907}'));

    let txt = gemini_web_mcp::drive::sanitize_google_docs_text(raw, false);
    assert!(!txt.contains("```"));
    assert!(!txt.contains('\u{ec03}') && !txt.contains('\u{ec02}'));
    assert!(txt.contains("fn main()"));
}

#[test]
fn health_summary_separates_historical_challenge_from_active_fallback_and_syncs_login() {
    use gemini_web_mcp::driver::MockBrowserDriver;
    use gemini_web_mcp::models::{ConversationState, DomProbeResult, SubtaskSpec};
    use gemini_web_mcp::scheduler::Scheduler;
    use gemini_web_mcp::state::AppStore;
    use std::sync::Arc;
    let dir = std::env::temp_dir().join(format!("gwm-health-test-{}", uuid::Uuid::new_v4().simple()));
    let cfg = AppConfig::load_or_create(Some(dir.clone())).unwrap();
    let store = AppStore::new(cfg, "webview2").unwrap();
    let sched = Scheduler::new(store.clone(), Arc::new(MockBrowserDriver::new()));
    let rec = sched
        .enqueue_subtask(SubtaskSpec {
            subtask_id: Some("old".into()),
            parent_task_id: Some("p".into()),
            title: Some("old wall".into()),
            prompt: "hi".into(),
            task_mode: Some("task".into()),
            model: None,
            skills: vec![],
            keep_context: Some(false),
            auto_delete_on_collect: Some(true),
            humanize_mode: None,
            typing_preset: None,
            drive_output: Some(DriveOutputMode::Off),
            drive_folder_id: None,
            expected_output_format: None,
            attachments: vec![],
            attach_dirs: vec![],
            strict_attachments: Some(false),
            depends_on: vec![],
            priority: 0,
            timeout_secs: Some(60),
            inject_upstream_outputs: false,
            upstream_mode: gemini_web_mcp::models::UpstreamMode::Summary,
            wait: false,
            wait_timeout_secs: None,
        })
        .unwrap();
    let mut old_rec = rec;
    old_rec.state = ConversationState::ChallengeRequired;
    old_rec.updated_at = chrono::Utc::now() - chrono::Duration::hours(22);
    store.insert_conversation(old_rec).unwrap();
    // Simulate a live logged-in probe with no active walls.
    let probe = DomProbeResult {
        logged_in: false,
        login_wall: false,
        challenge_wall: false,
        rate_limited: false,
        ..DomProbeResult::default()
    };
    store.set_login_state(true, "test", Some(probe));
    let hs = store.health_summary(17865, false, 0, false);
    assert_eq!(hs.challenge_required_conversations, 1);
    assert_eq!(hs.active_challenge_count, 0);
    assert_eq!(hs.historical_challenge_count, 1);
    assert!(!hs.fallback.fallback_recommended);
    // Top-level logged_in must remain strictly consistent with last_probe.logged_in.
    assert!(!hs.logged_in);
    assert!(hs.webview2_drive_fallback);
    assert!(!hs.drive_available);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn missing_attachments_warning_skips_greenfield_readme_generation() {
    use gemini_web_mcp::humanizer::detect_missing_attachments_warning;
    assert!(detect_missing_attachments_warning("请从零撰写一份 README.md 并说明 Cargo.toml 用法", false).is_none());
    assert!(detect_missing_attachments_warning("请重构 src/main.rs 并拆分模块", false).is_some());
}

#[test]
fn model_selection_and_recommendation_route_frontend_neon_backend_helium() {
    use gemini_web_mcp::models::{
        model_candidate_labels, recommend_model_for_prompt, resolve_effective_model,
    };
    assert_eq!(
        model_candidate_labels("neon"),
        vec!["Neon High", "Neon 高", "氖 高", "氖高", "Neon Pro", "Neon", "氖"]
    );
    assert_eq!(
        model_candidate_labels("helium"),
        vec!["Helium High", "Helium 高", "氦 高", "氦高", "Helium Pro", "Helium", "氦"]
    );
    assert_eq!(model_candidate_labels("highest")[0], "Ultra");
    assert!(model_candidate_labels("auto").is_empty());
    assert_eq!(recommend_model_for_prompt("设计一个带玻璃质感的矢量前端 UI 动画组件").0, "neon");
    assert_eq!(recommend_model_for_prompt("实现高并发 Rust 异步音频解码后端与 SQL 存储").0, "helium");
    assert_eq!(recommend_model_for_prompt("写一份项目总结").0, "highest");
    assert_eq!(
        resolve_effective_model(None, Some("auto_high"), "设计玻璃拟态 SVG UI 按钮").as_deref(),
        Some("neon")
    );
    assert_eq!(
        resolve_effective_model(Some("auto"), Some("auto_high"), "写一份总结"),
        None
    );
    assert_eq!(
        resolve_effective_model(None, Some("auto_high"), "写一份普通会议纪要").as_deref(),
        Some("highest")
    );
}

#[test]
fn wait_revision_since_wakes_immediately() {
    use gemini_web_mcp::state::AppStore;
    use std::time::{Duration, Instant};
    let dir = std::env::temp_dir().join(format!("gwm-condvar-test-{}", uuid::Uuid::new_v4().simple()));
    let cfg = AppConfig::load_or_create(Some(dir.clone())).unwrap();
    let store = AppStore::new(cfg, "mock").unwrap();
    let seen = store.revision();
    let st = store.clone();
    let handle = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(40));
        st.log("info", "test", None, "wake");
    });
    let start = Instant::now();
    let next = store.wait_revision_since(seen, Duration::from_secs(2));
    let elapsed = start.elapsed();
    handle.join().unwrap();
    assert!(next > seen);
    assert!(elapsed < Duration::from_millis(400), "expected early wakeup, took {elapsed:?}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn tab_render_stats_and_hidden_defaults_reduce_overhead() {
    use gemini_web_mcp::state::AppStore;
    let dir = std::env::temp_dir().join(format!("gwm-render-test-{}", uuid::Uuid::new_v4().simple()));
    let cfg = AppConfig::load_or_create(Some(dir.clone())).unwrap();
    assert!(!cfg.render_inactive_tabs);
    assert!(cfg.pause_console_ui_when_hidden);
    let store = AppStore::new(cfg, "webview2").unwrap();
    store.set_tab_render_stats(4, 1);
    let hs = store.health_summary(17865, false, 0, false);
    assert_eq!(hs.open_tabs, 4);
    assert_eq!(hs.visible_tabs, 1);
    assert_eq!(hs.hidden_tabs, 3);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn google_error_page_and_drive_file_plan_detection() {
    use gemini_web_mcp::drive::{
        build_drive_file_download_plan, is_bare_drive_id, is_google_error_page,
    };

    assert!(is_google_error_page("网页未找到", "", "text/html"));
    assert!(is_google_error_page("Google Drive", "<html>抱歉，您请求的文件不存在</html>", "text/html"));
    assert!(is_google_error_page("Page not found", "404. That's an error.", "text/html"));
    assert!(is_google_error_page("Doc", "<html><a href='https://accounts.google.com/ServiceLogin'>Sign in</a></html>", "text/html"));
    // Real documents mentioning error strings inside large bodies must NOT be rejected.
    let big_doc = format!("Technical guide discussing Page not found handling. {}", "x".repeat(5000));
    assert!(!is_google_error_page("Rust Error Handling Guide", &big_doc, "text/markdown"));
    assert!(!is_google_error_page("main.rs", "fn main() { println!(\"网页未找到\"); }", "text/x-rust"));

    assert!(is_bare_drive_id("1mqG8GrtABCDEF123456"));
    assert!(!is_bare_drive_id("https://docs.google.com/document/d/123/edit"));
    assert!(!is_bare_drive_id("https://drive.google.com/file/d/123/view"));

    let plan = build_drive_file_download_plan("1mqG8GrtABCDEF123456");
    assert_eq!(plan.origin_page_url, "https://drive.google.com/file/d/1mqG8GrtABCDEF123456/view");
    assert!(plan.export_url.contains("drive.usercontent.google.com/download?id=1mqG8GrtABCDEF123456"));
    assert!(plan.fallback_page_url.is_none());
}

#[test]
fn sanitize_google_docs_collapses_double_fences_and_adds_table_separator() {
    use gemini_web_mcp::drive::sanitize_google_docs_text;

    let raw = "Intro\n```\n```rust\nfn main() {}\n```\n```\n\n| Name | Role |\n| Neon | UI |\n| Helium | Systems |\n";
    let md = sanitize_google_docs_text(raw, true);
    assert!(md.contains("```rust\nfn main() {}\n```"), "got: {md}");
    assert!(!md.contains("```\n```rust"), "double fence not collapsed: {md}");
    assert!(md.contains("| Name | Role |\n| --- | --- |\n| Neon | UI |"), "missing table separator: {md}");

    // Existing valid table separator must not be duplicated.
    let already_ok = "| A | B |\n| --- | --- |\n| 1 | 2 |";
    let md2 = sanitize_google_docs_text(already_ok, true);
    assert_eq!(md2.matches("---").count(), 2, "separator duplicated: {md2}");
}

#[test]
fn write_artifact_turn_preserves_prior_turn_files() {
    use gemini_web_mcp::state::AppStore;
    let dir = std::env::temp_dir().join(format!("gwm-turn-art-{}", uuid::Uuid::new_v4().simple()));
    let cfg = AppConfig::load_or_create(Some(dir.clone())).unwrap();
    let store = AppStore::new(cfg, "mock").unwrap();

    let (p1, _, _) = store
        .write_artifact_turn("c_test123", 1, "Turn Test", "https://gemini.google.com/app/1", "turn one body")
        .unwrap();
    let (p2, _, _) = store
        .write_artifact_turn("c_test123", 2, "Turn Test", "https://gemini.google.com/app/1", "turn two body")
        .unwrap();

    assert_ne!(p1, p2);
    assert!(p1.file_name().unwrap().to_string_lossy() == "c_test123.md");
    assert!(p2.file_name().unwrap().to_string_lossy() == "c_test123_t2.md");
    assert!(std::fs::read_to_string(&p1).unwrap().contains("turn one body"));
    assert!(std::fs::read_to_string(&p2).unwrap().contains("turn two body"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn unloaded_blank_tab_probe_does_not_overwrite_logged_in_state() {
    use gemini_web_mcp::models::DomProbeResult;
    use gemini_web_mcp::state::AppStore;
    let dir = std::env::temp_dir().join(format!("gwm-probe-guard-{}", uuid::Uuid::new_v4().simple()));
    let cfg = AppConfig::load_or_create(Some(dir.clone())).unwrap();
    let store = AppStore::new(cfg, "webview2").unwrap();

    let signed_in = DomProbeResult {
        title: "Gemini".into(),
        logged_in: true,
        input_found: true,
        ..DomProbeResult::default()
    };
    store.set_login_state(true, "ready", Some(signed_in));
    assert!(store.health_summary(17865, false, 0, false).logged_in);

    // Concurrent background tab still loading (blank title, no input, no wall).
    let blank_loading = DomProbeResult {
        title: String::new(),
        logged_in: false,
        login_wall: false,
        challenge_wall: false,
        rate_limited: false,
        input_found: false,
        ..DomProbeResult::default()
    };
    store.set_login_state(false, "loading", Some(blank_loading));
    assert!(store.health_summary(17865, false, 0, false).logged_in);

    // Hydrating composer visible before OneBar account marker mounts must NOT clobber signed-in state.
    let hydrating_composer = DomProbeResult {
        title: "Google Gemini".into(),
        logged_in: false,
        login_wall: false,
        challenge_wall: false,
        rate_limited: false,
        input_found: true,
        ..DomProbeResult::default()
    };
    store.set_login_state(false, "Prompt input found, but account marker not detected yet", Some(hydrating_composer));
    assert!(store.health_summary(17865, false, 0, false).logged_in);

    // A genuine login_wall MUST still flip logged_in to false.
    let wall = DomProbeResult {
        title: "Sign in".into(),
        logged_in: false,
        login_wall: true,
        ..DomProbeResult::default()
    };
    store.set_login_state(false, "sign in required", Some(wall));
    assert!(!store.health_summary(17865, false, 0, false).logged_in);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn bridge_js_hidden_tab_fallbacks_and_shadow_dom_stop_detection() {
    use gemini_web_mcp::bridge_js::{js_poll_response, js_probe_dom};
    use gemini_web_mcp::config::SelectorOverrides;

    let poll_script = js_poll_response(&SelectorOverrides::default());
    let probe_script = js_probe_dom(&SelectorOverrides::default(), None);
    // Verify Shadow DOM deep query + hidden-tab fallback for Stop/Input/Mode are present,
    // and avoid false-positive aria-busy matches that stay set on completed Gemini responses.
    assert!(poll_script.contains("function queryAllDeep("));
    assert!(poll_script.contains(":hidden-tab"));
    assert!(poll_script.contains("button[data-test-id*=\"stop\" i]"));
    assert!(!poll_script.contains("model-response:last-of-type [aria-busy=\"true\"]"));
    assert!(probe_script.contains("function queryAllDeep("));

    // Also verify transient Gemini error response detection (including false-positive resistance).
    use gemini_web_mcp::scheduler::is_gemini_transient_error_response;
    assert!(is_gemini_transient_error_response("I seem to be encountering an error."));
    assert!(is_gemini_transient_error_response("我似乎遇到了错误，请稍后重试。"));
    assert!(is_gemini_transient_error_response("Sorry, something went wrong."));
    assert!(!is_gemini_transient_error_response("Return `\"An error occurred\"` when HTTP status >= 500."));
    assert!(!is_gemini_transient_error_response("The UI displays 'Something went wrong' when the network is offline."));
    assert!(!is_gemini_transient_error_response("Here is the complete Rust implementation...\n".repeat(20).as_str()));

    // Verify add_web_mcp uses PostWebMessageAsJson receiver rather than plaintext secrets in eval JS,
    // and model/mode pickers support Shadow DOM + hidden-tab fallback.
    use gemini_web_mcp::bridge_js::{
        js_fill_add_web_mcp_form, js_install_web_mcp_secret_receiver, js_pick_model_option,
        js_pick_open_menu_mode,
    };
    let rx_js = js_install_web_mcp_secret_receiver("nonce-abc");
    assert!(rx_js.contains("chrome.webview.addEventListener"));
    let fill_js = js_fill_add_web_mcp_form("https://mcp.example.com", Some("Test"), None, Some("nonce-abc"));
    assert!(!fill_js.contains("super-secret"));
    assert!(fill_js.contains("__gwmMcpSecretMatched"));
    assert!(js_pick_model_option("neon", true).contains("queryAllDeep"));
    assert!(js_pick_model_option("neon", false).contains("isNotHidden"));
    assert!(js_pick_open_menu_mode(&gemini_web_mcp::models::TaskMode::Agent).contains("queryAllDeep"));
    assert!(js_pick_open_menu_mode(&gemini_web_mcp::models::TaskMode::Agent).contains("isNotHidden"));
}

#[test]
fn chat_mode_alias_model_picker_and_canvas_poll_js() {
    use gemini_web_mcp::bridge_js::{
        js_count_attachments, js_open_model_picker, js_pick_model_option, js_poll_response,
        js_submit,
    };
    use gemini_web_mcp::config::SelectorOverrides;
    use gemini_web_mcp::models::TaskMode;

    assert_eq!(TaskMode::parse("chat"), TaskMode::Default);
    assert_eq!(TaskMode::parse("chat_mode"), TaskMode::Default);
    assert_eq!(TaskMode::parse("对话"), TaskMode::Default);
    assert_eq!(TaskMode::parse("聊天"), TaskMode::Default);

    let ov = SelectorOverrides::default();
    let picker = js_open_model_picker(&ov, "highest");
    assert!(picker.contains("Neon 高"));
    assert!(picker.contains("Helium 高"));
    assert!(picker.contains("curLower === 'neon'"));

    let pick_no_close = js_pick_model_option("neon", false);
    assert!(pick_no_close.contains("const closeOnMiss = false;"));
    assert!(pick_no_close.contains("available_count"));

    let cnt = js_count_attachments(&ov, Some("shot.png"));
    assert!(cnt.contains("matched_filename"));
    assert!(cnt.contains("upload_error"));
    assert!(cnt.contains("hasMatchedAncestor"));

    let sub = js_submit(&ov);
    assert!(sub.contains("send_disabled"));

    let poll = js_poll_response(&ov);
    assert!(poll.contains("extractCanvasArtifacts"));
    assert!(poll.contains("immersive-editor"));
    assert!(poll.contains(".cm-content"));
    assert!(poll.contains("hasRichContent"));
}

#[test]
fn gdrive_cmd_metacharacter_rejection_and_timeout_bounds() {
    let dcfg = gemini_web_mcp::config::DriveConfig {
        gdrive_bin: "fake_wrapper.cmd".to_string(),
        ..Default::default()
    };
    let collector = DriveCollector::new(dcfg);
    // On Windows, passing shell metacharacters through a .cmd wrapper must be refused.
    #[cfg(target_os = "windows")]
    {
        let err = collector
            .search_by_name("report & calc.exe", None)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("metacharacters"),
            "expected cmd metacharacter refusal, got: {err}"
        );
    }
}

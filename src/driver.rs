use crate::config::SelectorOverrides;
use crate::drive::WebViewDriveDownload;
use crate::models::{DomProbeResult, TaskMode};
use crate::typing::TypingStep;
use anyhow::Result;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModeSwitchReport {
    pub applied: bool,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PollResponse {
    pub url: String,
    pub remote_id: Option<String>,
    pub generating: bool,
    pub response_count: usize,
    pub text: String,
    #[serde(default)]
    pub drive_links: Vec<String>,
    pub login_wall: bool,
    pub challenge_wall: bool,
    pub rate_limited: bool,
}

/// Abstraction over the embedded WebView2 browser pool so both real GUI execution
/// and deterministic automated integration tests share the exact same scheduler logic.
pub trait BrowserDriver: Send + Sync {
    fn kind(&self) -> &'static str;

    /// Open a tab if not already open. Returns `Ok(true)` if a new tab was created,
    /// or `Ok(false)` if an existing open tab was reused.
    fn ensure_tab(&self, conv_id: &str, url: &str) -> Result<bool>;

    /// Navigate or reload an existing tab to `url` (used to recover from stalled SPA hydration).
    fn navigate_tab(&self, _conv_id: &str, _url: &str) -> Result<()> {
        Ok(())
    }

    fn close_tab(&self, conv_id: &str) -> Result<()>;

    fn focus_tab(&self, conv_id: &str) -> Result<()>;

    fn probe(&self, conv_id: &str, overrides: &SelectorOverrides, target_remote_id: Option<&str>) -> Result<DomProbeResult>;

    fn switch_mode(&self, conv_id: &str, overrides: &SelectorOverrides, mode: &TaskMode) -> Result<ModeSwitchReport>;

    /// Switch the Gemini Web model service via the composer model dropdown (e.g. `neon`, `helium`).
    fn switch_model(&self, _conv_id: &str, _overrides: &SelectorOverrides, _model: &str) -> Result<ModeSwitchReport> {
        Ok(ModeSwitchReport {
            applied: false,
            note: "model switching not supported by this driver".to_string(),
        })
    }

    fn focus_input(&self, conv_id: &str, overrides: &SelectorOverrides) -> Result<()>;

    fn run_typing_step(&self, conv_id: &str, overrides: &SelectorOverrides, step: &TypingStep) -> Result<()>;

    fn read_input_text(&self, conv_id: &str, overrides: &SelectorOverrides) -> Result<String>;

    fn sync_input_exact(&self, conv_id: &str, overrides: &SelectorOverrides, text: &str) -> Result<()>;

    fn submit(&self, conv_id: &str, overrides: &SelectorOverrides) -> Result<()>;

    fn poll_response(&self, conv_id: &str, overrides: &SelectorOverrides) -> Result<PollResponse>;

    fn delete_remote_chat(&self, conv_id: &str, remote_id: &str) -> Result<()>;

    /// Fetch a Google Drive/Docs artifact directly using the embedded WebView2 session cookies
    /// (shares WinINET proxy and signed-in Google session, bypassing external CLI tunnels).
    fn fetch_drive_via_webview(
        &self,
        _url_or_id: &str,
        _export_format: Option<&str>,
    ) -> Result<WebViewDriveDownload> {
        anyhow::bail!("WebView2 direct Drive fetch is not supported by this driver")
    }

    /// Attach a file or image into the conversation composer (preferring clipboard paste).
    /// Returns the method that succeeded (e.g. `"clipboard_paste"`, `"drop_event"`, `"file_input"`).
    fn attach_file(
        &self,
        _conv_id: &str,
        _overrides: &SelectorOverrides,
        _filename: &str,
        _mime_type: &str,
        _bytes: &[u8],
    ) -> Result<String> {
        anyhow::bail!("file/image paste attachment is not supported by this driver")
    }

    /// Invoke a Gemini Web skill via `@skill_name` inside the composer without clearing existing text.
    fn invoke_skill(
        &self,
        _conv_id: &str,
        _overrides: &SelectorOverrides,
        skill_name: &str,
    ) -> Result<crate::models::SkillInvokeResult> {
        Ok(crate::models::SkillInvokeResult {
            skill: skill_name.to_string(),
            applied: false,
            method: "unsupported".to_string(),
            matched_label: None,
            note: Some("skill invocation not supported by this driver".to_string()),
        })
    }

    /// Ensure cursor is at the end of the composer with trailing whitespace so pasted text keeps `@skill` chips.
    fn append_composer_separator(&self, _conv_id: &str, _overrides: &SelectorOverrides) -> Result<()> {
        Ok(())
    }

    /// List skills from `https://gemini.google.com/customize/skills`.
    fn list_skills(
        &self,
        _query: Option<&str>,
        _installed_only: bool,
    ) -> Result<Vec<crate::models::GeminiWebSkill>> {
        anyhow::bail!("listing Gemini Web skills is not supported by this driver")
    }

    /// Create a skill via `https://gemini.google.com/customize/skills?skillEditor` (or upload).
    fn create_skill(
        &self,
        _req: &crate::models::CreateSkillRequest,
    ) -> Result<crate::models::CreateSkillResult> {
        anyhow::bail!("creating Gemini Web skills is not supported by this driver")
    }

    /// Delete a skill from `https://gemini.google.com/customize/skills`.
    fn delete_skill(&self, _name: &str) -> Result<serde_json::Value> {
        anyhow::bail!("deleting Gemini Web skills is not supported by this driver")
    }

    /// List connected apps / custom MCP servers from Gemini Web Customize -> Connected Apps.
    fn list_web_mcps(&self, _apps_url: Option<&str>) -> Result<serde_json::Value> {
        anyhow::bail!("listing custom Web MCP apps is not supported by this driver")
    }

    /// Add a custom remote HTTPS MCP server on Gemini Web Customize -> Connected Apps.
    fn add_web_mcp(
        &self,
        _req: &crate::models::AddWebMcpRequest,
    ) -> Result<crate::models::AddWebMcpResult> {
        anyhow::bail!("adding custom Web MCP apps is not supported by this driver")
    }

    /// Remove/disconnect a custom MCP app on Gemini Web Customize -> Connected Apps.
    fn remove_web_mcp(&self, _name: &str, _apps_url: Option<&str>) -> Result<serde_json::Value> {
        anyhow::bail!("removing custom Web MCP apps is not supported by this driver")
    }

    /// Run a DOM probe against a transient tab pointing at any `https://gemini.google.com/*` URL.
    fn probe_url(
        &self,
        _url: &str,
        _overrides: &SelectorOverrides,
    ) -> Result<DomProbeResult> {
        anyhow::bail!("probing custom Gemini URLs is not supported by this driver")
    }

    /// Capture a PNG screenshot of the specified embedded tab (or `__login__`).
    fn capture_screenshot(&self, _conv_id: &str) -> Result<Vec<u8>> {
        anyhow::bail!("screenshot capture is not supported by this driver")
    }

    /// Show or hide the optional desktop console GUI window without stopping background workers.
    fn set_window_visible(&self, _visible: bool) -> Result<()> {
        Ok(())
    }

    /// Gracefully terminate the background daemon process and its HTTP bridge.
    fn request_shutdown(&self) -> Result<()> {
        Ok(())
    }

    /// Whether typing delays should actually sleep (false for fast unit tests).
    fn real_delays(&self) -> bool {
        true
    }

    fn poll_interval(&self) -> Duration {
        Duration::from_millis(900)
    }
}

/// Deterministic mock browser driver for comprehensive automated tests.
#[derive(Clone, Default)]
pub struct MockBrowserDriver {
    inner: Arc<Mutex<MockState>>,
}

type ResponseGenerator = Arc<dyn Fn(&str, usize, &str) -> String + Send + Sync>;
type DriveLinksGenerator = Arc<dyn Fn(&str, usize, &str) -> Vec<String> + Send + Sync>;
type DriveFetchHandler = Arc<dyn Fn(&str, Option<&str>) -> Result<WebViewDriveDownload> + Send + Sync>;

#[derive(Default)]
struct MockState {
    tabs: HashMap<String, MockTab>,
    pub login_wall: bool,
    pub challenge_wall: bool,
    pub rate_limited: bool,
    pub crash_once: HashMap<String, bool>,
    pub delete_should_fail: bool,
    pub deleted_remote_ids: Vec<String>,
    pub submitted_prompts: Vec<(String, String)>,
    pub attached_files: Vec<(String, String, String, usize)>,
    pub invoked_skills: Vec<(String, String)>,
    pub skills: Vec<crate::models::GeminiWebSkill>,
    pub web_mcps: Vec<crate::models::GeminiWebMcpApp>,
    pub probe_warmup_failures: HashMap<String, usize>,
    pub screenshot_transient_failures: HashMap<String, usize>,
    pub screenshot_attempts: HashMap<String, usize>,
    pub probe_calls: HashMap<String, usize>,
    pub stale_poll_prefix: HashMap<String, (usize, usize, String)>,
    pub refresh_calls: Vec<(String, String)>,
    pub response_generator: Option<ResponseGenerator>,
    pub drive_links_generator: Option<DriveLinksGenerator>,
    pub drive_fetch_handler: Option<DriveFetchHandler>,
    pub next_remote_seq: usize,
}

struct MockTab {
    url: String,
    remote_id: String,
    input_buf: String,
    turn_count: usize,
    poll_ticks: usize,
    last_response: String,
    last_drive_links: Vec<String>,
}

impl MockBrowserDriver {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_login_wall(&self, v: bool) {
        self.inner.lock().login_wall = v;
    }

    pub fn set_challenge_wall(&self, v: bool) {
        self.inner.lock().challenge_wall = v;
    }

    pub fn set_rate_limited(&self, v: bool) {
        self.inner.lock().rate_limited = v;
    }

    pub fn set_delete_should_fail(&self, v: bool) {
        self.inner.lock().delete_should_fail = v;
    }

    pub fn fail_next_probe_for(&self, conv_id: &str) {
        self.inner.lock().crash_once.insert(conv_id.to_string(), true);
    }

    pub fn set_probe_warmup_failures(&self, conv_id: &str, count: usize) {
        self.inner.lock().probe_warmup_failures.insert(conv_id.to_string(), count);
    }

    pub fn set_screenshot_transient_failures(&self, conv_id: &str, count: usize) {
        self.inner
            .lock()
            .screenshot_transient_failures
            .insert(conv_id.to_string(), count);
    }

    pub fn screenshot_attempts(&self, conv_id: &str) -> usize {
        self.inner
            .lock()
            .screenshot_attempts
            .get(conv_id)
            .copied()
            .unwrap_or(0)
    }

    pub fn probe_calls(&self, conv_id: &str) -> usize {
        self.inner
            .lock()
            .probe_calls
            .get(conv_id)
            .copied()
            .unwrap_or(0)
    }

    /// Simulate late history hydration on a reopened tab: the first `ticks` polls return
    /// `(response_count, old_text, generating=false)` before the new turn's response appears.
    pub fn set_stale_poll_prefix(
        &self,
        conv_id: &str,
        ticks: usize,
        response_count: usize,
        old_text: impl Into<String>,
    ) {
        self.inner
            .lock()
            .stale_poll_prefix
            .insert(conv_id.to_string(), (ticks, response_count, old_text.into()));
    }

    pub fn refresh_calls(&self) -> Vec<(String, String)> {
        self.inner.lock().refresh_calls.clone()
    }

    pub fn set_response_generator<F>(&self, f: F)
    where
        F: Fn(&str, usize, &str) -> String + Send + Sync + 'static,
    {
        self.inner.lock().response_generator = Some(Arc::new(f));
    }

    pub fn set_drive_links_generator<F>(&self, f: F)
    where
        F: Fn(&str, usize, &str) -> Vec<String> + Send + Sync + 'static,
    {
        self.inner.lock().drive_links_generator = Some(Arc::new(f));
    }

    pub fn set_drive_fetch_handler<F>(&self, f: F)
    where
        F: Fn(&str, Option<&str>) -> Result<WebViewDriveDownload> + Send + Sync + 'static,
    {
        self.inner.lock().drive_fetch_handler = Some(Arc::new(f));
    }

    pub fn deleted_remote_ids(&self) -> Vec<String> {
        self.inner.lock().deleted_remote_ids.clone()
    }

    pub fn submitted_prompts(&self) -> Vec<(String, String)> {
        self.inner.lock().submitted_prompts.clone()
    }

    pub fn attached_files(&self) -> Vec<(String, String, String, usize)> {
        self.inner.lock().attached_files.clone()
    }

    pub fn invoked_skills(&self) -> Vec<(String, String)> {
        self.inner.lock().invoked_skills.clone()
    }

    pub fn open_tab_count(&self) -> usize {
        self.inner.lock().tabs.len()
    }
}

impl BrowserDriver for MockBrowserDriver {
    fn kind(&self) -> &'static str {
        "mock"
    }

    fn ensure_tab(&self, conv_id: &str, url: &str) -> Result<bool> {
        let mut g = self.inner.lock();
        if g.tabs.contains_key(conv_id) {
            return Ok(false);
        }
        g.next_remote_seq += 1;
        let rid = format!("mockchat{:04}", g.next_remote_seq);
        let actual_url = if url.contains("/app/") {
            url.to_string()
        } else {
            format!("https://gemini.google.com/app/{rid}")
        };
        g.tabs.insert(
            conv_id.to_string(),
            MockTab {
                url: actual_url,
                remote_id: rid,
                input_buf: String::new(),
                turn_count: 0,
                poll_ticks: 0,
                last_response: String::new(),
                last_drive_links: Vec::new(),
            },
        );
        Ok(true)
    }

    fn navigate_tab(&self, conv_id: &str, url: &str) -> Result<()> {
        let mut g = self.inner.lock();
        g.refresh_calls.push((conv_id.to_string(), url.to_string()));
        if let Some(tab) = g.tabs.get_mut(conv_id) {
            tab.url = url.to_string();
        }
        Ok(())
    }

    fn close_tab(&self, conv_id: &str) -> Result<()> {
        self.inner.lock().tabs.remove(conv_id);
        Ok(())
    }

    fn focus_tab(&self, _conv_id: &str) -> Result<()> {
        Ok(())
    }

    fn probe(
        &self,
        conv_id: &str,
        _overrides: &SelectorOverrides,
        _target_remote_id: Option<&str>,
    ) -> Result<DomProbeResult> {
        let mut g = self.inner.lock();
        *g.probe_calls.entry(conv_id.to_string()).or_insert(0) += 1;
        if g.crash_once.remove(conv_id).unwrap_or(false) {
            anyhow::bail!("simulated WebView renderer crash");
        }
        let (tab_url, tab_rid, turn_count, last_resp_len) = {
            let tab = g
                .tabs
                .get(conv_id)
                .ok_or_else(|| anyhow::anyhow!("tab not open: {conv_id}"))?;
            (
                tab.url.clone(),
                tab.remote_id.clone(),
                tab.turn_count,
                tab.last_response.len(),
            )
        };
        if let Some(rem) = g.probe_warmup_failures.get_mut(conv_id) {
            if *rem > 0 {
                *rem -= 1;
                return Ok(DomProbeResult {
                    url: tab_url,
                    title: String::new(),
                    logged_in: false,
                    login_wall: false,
                    challenge_wall: false,
                    rate_limited: false,
                    input_found: false,
                    diagnostic_note: Some("Prompt input not found yet".into()),
                    ..Default::default()
                });
            }
        }
        let logged_in = !g.login_wall;
        Ok(DomProbeResult {
            url: tab_url,
            title: "Gemini (Mock)".into(),
            logged_in,
            login_wall: g.login_wall,
            challenge_wall: g.challenge_wall,
            rate_limited: g.rate_limited,
            input_found: logged_in,
            send_found: logged_in,
            stop_found: false,
            mode_button_found: logged_in,
            response_count: turn_count,
            latest_response_len: last_resp_len,
            sidebar_chat_found: true,
            detected_remote_id: Some(tab_rid),
            matched_selectors: serde_json::json!({ "input": "mock" }),
            diagnostic_note: Some("mock ok".into()),
        })
    }

    fn switch_mode(
        &self,
        _conv_id: &str,
        _overrides: &SelectorOverrides,
        mode: &TaskMode,
    ) -> Result<ModeSwitchReport> {
        Ok(ModeSwitchReport {
            applied: true,
            note: format!("mock switched to {}", mode.as_key()),
        })
    }

    fn switch_model(&self, conv_id: &str, _overrides: &SelectorOverrides, model: &str) -> Result<ModeSwitchReport> {
        let g = self.inner.lock();
        if !g.tabs.contains_key(conv_id) {
            anyhow::bail!("mock tab not found: {conv_id}");
        }
        Ok(ModeSwitchReport {
            applied: true,
            note: format!("mock switched model to {model}"),
        })
    }

    fn focus_input(&self, conv_id: &str, _overrides: &SelectorOverrides) -> Result<()> {
        let mut g = self.inner.lock();
        if let Some(tab) = g.tabs.get_mut(conv_id) {
            tab.input_buf.clear();
            Ok(())
        } else {
            anyhow::bail!("tab not found: {conv_id}")
        }
    }

    fn run_typing_step(
        &self,
        conv_id: &str,
        _overrides: &SelectorOverrides,
        step: &TypingStep,
    ) -> Result<()> {
        let mut g = self.inner.lock();
        let tab = g
            .tabs
            .get_mut(conv_id)
            .ok_or_else(|| anyhow::anyhow!("tab not found: {conv_id}"))?;
        match step {
            TypingStep::InsertChar { ch, .. } => tab.input_buf.push_str(ch),
            TypingStep::ImeCommit { committed, .. } => tab.input_buf.push_str(committed),
            TypingStep::PasteText { text, .. } => tab.input_buf.push_str(text),
            TypingStep::Backspace { .. } => {
                tab.input_buf.pop();
            }
            TypingStep::NewLineShiftEnter { .. } => tab.input_buf.push('\n'),
            _ => {}
        }
        Ok(())
    }

    fn read_input_text(&self, conv_id: &str, _overrides: &SelectorOverrides) -> Result<String> {
        let g = self.inner.lock();
        Ok(g.tabs
            .get(conv_id)
            .map(|t| t.input_buf.clone())
            .unwrap_or_default())
    }

    fn sync_input_exact(
        &self,
        conv_id: &str,
        _overrides: &SelectorOverrides,
        text: &str,
    ) -> Result<()> {
        let mut g = self.inner.lock();
        if let Some(tab) = g.tabs.get_mut(conv_id) {
            tab.input_buf = text.to_string();
        }
        Ok(())
    }

    fn submit(&self, conv_id: &str, _overrides: &SelectorOverrides) -> Result<()> {
        let mut g = self.inner.lock();
        let prompt = {
            let tab = g
                .tabs
                .get_mut(conv_id)
                .ok_or_else(|| anyhow::anyhow!("tab not found: {conv_id}"))?;
            let p = std::mem::take(&mut tab.input_buf);
            tab.turn_count += 1;
            tab.poll_ticks = 0;
            p
        };
        let turn_count = g.tabs[conv_id].turn_count;
        let resp = if let Some(ref gen) = g.response_generator {
            gen(conv_id, turn_count, &prompt)
        } else {
            format!("Mock Gemini response (turn {turn_count}) for: {prompt}")
        };
        let dom_links = g
            .drive_links_generator
            .as_ref()
            .map(|f| f(conv_id, turn_count, &prompt))
            .unwrap_or_default();
        if let Some(tab) = g.tabs.get_mut(conv_id) {
            tab.last_response = resp;
            tab.last_drive_links = dom_links;
        }
        g.submitted_prompts.push((conv_id.to_string(), prompt));
        Ok(())
    }

    fn poll_response(&self, conv_id: &str, _overrides: &SelectorOverrides) -> Result<PollResponse> {
        let mut g = self.inner.lock();
        let login_wall = g.login_wall;
        let challenge_wall = g.challenge_wall;
        let rate_limited = g.rate_limited;
        let stale_override = if let Some((rem, stale_cnt, stale_txt)) = g.stale_poll_prefix.get_mut(conv_id) {
            if *rem > 0 {
                *rem -= 1;
                Some((*stale_cnt, stale_txt.clone()))
            } else {
                None
            }
        } else {
            None
        };
        let tab = g
            .tabs
            .get_mut(conv_id)
            .ok_or_else(|| anyhow::anyhow!("tab not found: {conv_id}"))?;
        if let Some((stale_cnt, stale_txt)) = stale_override {
            return Ok(PollResponse {
                url: tab.url.clone(),
                remote_id: Some(tab.remote_id.clone()),
                generating: false,
                response_count: stale_cnt,
                text: stale_txt,
                drive_links: Vec::new(),
                login_wall,
                challenge_wall,
                rate_limited,
            });
        }
        tab.poll_ticks += 1;
        let generating = tab.poll_ticks < 2;
        let text = if generating {
            tab.last_response.chars().take(tab.last_response.len() / 2 + 1).collect()
        } else {
            tab.last_response.clone()
        };
        Ok(PollResponse {
            url: tab.url.clone(),
            remote_id: Some(tab.remote_id.clone()),
            generating,
            response_count: tab.turn_count,
            text,
            drive_links: if generating {
                Vec::new()
            } else {
                tab.last_drive_links.clone()
            },
            login_wall,
            challenge_wall,
            rate_limited,
        })
    }

    fn delete_remote_chat(&self, conv_id: &str, remote_id: &str) -> Result<()> {
        let mut g = self.inner.lock();
        if g.delete_should_fail {
            anyhow::bail!("simulated delete UI failure");
        }
        g.deleted_remote_ids.push(remote_id.to_string());
        g.tabs.remove(conv_id);
        Ok(())
    }

    fn fetch_drive_via_webview(
        &self,
        url_or_id: &str,
        export_format: Option<&str>,
    ) -> Result<WebViewDriveDownload> {
        let handler = self.inner.lock().drive_fetch_handler.clone();
        match handler {
            Some(f) => f(url_or_id, export_format),
            None => anyhow::bail!("mock drive fetch handler not configured"),
        }
    }

    fn attach_file(
        &self,
        conv_id: &str,
        _overrides: &SelectorOverrides,
        filename: &str,
        mime_type: &str,
        bytes: &[u8],
    ) -> Result<String> {
        self.inner.lock().attached_files.push((
            conv_id.to_string(),
            filename.to_string(),
            mime_type.to_string(),
            bytes.len(),
        ));
        Ok("clipboard_paste".to_string())
    }

    fn invoke_skill(
        &self,
        conv_id: &str,
        _overrides: &SelectorOverrides,
        skill_name: &str,
    ) -> Result<crate::models::SkillInvokeResult> {
        let mut g = self.inner.lock();
        g.invoked_skills.push((conv_id.to_string(), skill_name.to_string()));
        let matched = g
            .skills
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(skill_name))
            .map(|s| s.name.clone());
        if let Some(tab) = g.tabs.get_mut(conv_id) {
            if !tab.input_buf.is_empty() && !tab.input_buf.ends_with(' ') {
                tab.input_buf.push(' ');
            }
            tab.input_buf.push('@');
            tab.input_buf.push_str(skill_name);
        }
        Ok(crate::models::SkillInvokeResult {
            skill: skill_name.to_string(),
            applied: matched.is_some(),
            method: if matched.is_some() {
                "mention_chip".to_string()
            } else {
                "inline_text".to_string()
            },
            matched_label: matched,
            note: Some("mock skill invocation".to_string()),
        })
    }

    fn append_composer_separator(&self, conv_id: &str, _overrides: &SelectorOverrides) -> Result<()> {
        let mut g = self.inner.lock();
        if let Some(tab) = g.tabs.get_mut(conv_id) {
            if !tab.input_buf.is_empty() && !tab.input_buf.ends_with(' ') {
                tab.input_buf.push(' ');
            }
        }
        Ok(())
    }

    fn list_skills(
        &self,
        query: Option<&str>,
        installed_only: bool,
    ) -> Result<Vec<crate::models::GeminiWebSkill>> {
        let g = self.inner.lock();
        let ql = query.map(|q| q.trim().to_ascii_lowercase()).filter(|q| !q.is_empty());
        Ok(g.skills
            .iter()
            .filter(|s| !installed_only || s.installed)
            .filter(|s| {
                ql.as_ref().is_none_or(|q| {
                    s.name.to_ascii_lowercase().contains(q)
                        || s.description.to_ascii_lowercase().contains(q)
                })
            })
            .cloned()
            .collect())
    }

    fn create_skill(
        &self,
        req: &crate::models::CreateSkillRequest,
    ) -> Result<crate::models::CreateSkillResult> {
        let mut g = self.inner.lock();
        let url = req
            .editor_url
            .clone()
            .unwrap_or_else(|| "https://gemini.google.com/customize/skills?skillEditor".to_string());
        if !url.starts_with("https://gemini.google.com/") {
            anyhow::bail!("editor_url must stay on https://gemini.google.com/");
        }
        let skill = crate::models::GeminiWebSkill {
            name: req.name.clone(),
            description: req.description.clone().unwrap_or_default(),
            installed: true,
            section: "installed".to_string(),
            url: Some("https://gemini.google.com/customize/skills".to_string()),
        };
        if req.save {
            g.skills.retain(|s| !s.name.eq_ignore_ascii_case(&req.name));
            g.skills.push(skill);
        }
        Ok(crate::models::CreateSkillResult {
            ok: true,
            applied: true,
            saved: req.save,
            verified_in_list: req.save,
            name: req.name.clone(),
            url,
            editor_fields_found: vec!["name".into(), "description".into(), "instructions".into()],
            available_buttons: vec!["保存".into(), "取消".into()],
            diagnostic_note: "mock skill created".to_string(),
        })
    }

    fn delete_skill(&self, name: &str) -> Result<serde_json::Value> {
        let mut g = self.inner.lock();
        let before = g.skills.len();
        g.skills.retain(|s| !s.name.eq_ignore_ascii_case(name));
        let removed = g.skills.len() < before;
        Ok(serde_json::json!({ "ok": removed, "name": name, "removed": removed }))
    }

    fn list_web_mcps(&self, _apps_url: Option<&str>) -> Result<serde_json::Value> {
        let g = self.inner.lock();
        Ok(serde_json::json!({
            "ok": true,
            "url": "https://gemini.google.com/customize/connectors",
            "apps": g.web_mcps.clone(),
            "custom_add_available": true,
            "diagnostic_note": "mock web MCP list"
        }))
    }

    fn add_web_mcp(
        &self,
        req: &crate::models::AddWebMcpRequest,
    ) -> Result<crate::models::AddWebMcpResult> {
        if !req.server_url.trim().starts_with("https://") {
            anyhow::bail!("server_url must use https://");
        }
        let mut g = self.inner.lock();
        let app_name = req
            .name
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| req.server_url.clone());
        let mut matched_fields = vec!["server_url".to_string()];
        if req.name.is_some() {
            matched_fields.push("name".to_string());
        }
        if req.description.is_some() {
            matched_fields.push("description".to_string());
        }
        if req.client_id.is_some() {
            matched_fields.push("client_id".to_string());
        }
        if req.client_secret.is_some() {
            matched_fields.push("client_secret".to_string());
        }
        if req.bearer_token.is_some() {
            matched_fields.push("bearer_token".to_string());
        }
        g.web_mcps.push(crate::models::GeminiWebMcpApp {
            name: app_name,
            description: req.description.clone().unwrap_or_default(),
            connected: req.auth_type.as_deref() != Some("oauth"),
            is_custom: true,
            server_url: Some(req.server_url.clone()),
            section: "custom".to_string(),
        });
        Ok(crate::models::AddWebMcpResult {
            ok: true,
            applied: true,
            oauth_required: req.auth_type.as_deref() == Some("oauth"),
            url: "https://gemini.google.com/customize/connectors".to_string(),
            matched_fields,
            available_buttons: vec!["下一步".into()],
            diagnostic_note: "mock custom Web MCP added".to_string(),
        })
    }

    fn capture_screenshot(&self, conv_id: &str) -> Result<Vec<u8>> {
        let mut g = self.inner.lock();
        *g.screenshot_attempts.entry(conv_id.to_string()).or_insert(0) += 1;
        if let Some(rem) = g.screenshot_transient_failures.get_mut(conv_id) {
            if *rem > 0 {
                *rem -= 1;
                anyhow::bail!("CapturePreview invocation failed: 0x8007139F");
            }
        }
        // Minimal valid 1x1 transparent PNG for deterministic integration tests.
        const TINY_PNG: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00,
            0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        Ok(TINY_PNG.to_vec())
    }

    fn remove_web_mcp(&self, name: &str, _apps_url: Option<&str>) -> Result<serde_json::Value> {
        let mut g = self.inner.lock();
        let before = g.web_mcps.len();
        g.web_mcps.retain(|a| !a.name.eq_ignore_ascii_case(name));
        let removed = g.web_mcps.len() < before;
        Ok(serde_json::json!({ "ok": removed, "name": name, "removed": removed }))
    }

    fn probe_url(&self, url: &str, _overrides: &SelectorOverrides) -> Result<DomProbeResult> {
        if !url.starts_with("https://gemini.google.com/") {
            anyhow::bail!("probe url must stay on https://gemini.google.com/");
        }
        Ok(DomProbeResult {
            url: url.to_string(),
            title: "Gemini (Mock Probe URL)".to_string(),
            logged_in: true,
            input_found: url.contains("/app"),
            diagnostic_note: Some("mock probe_url ok".to_string()),
            ..Default::default()
        })
    }

    fn real_delays(&self) -> bool {
        false
    }

    fn poll_interval(&self) -> Duration {
        Duration::from_millis(10)
    }
}

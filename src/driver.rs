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

    fn ensure_tab(&self, conv_id: &str, url: &str) -> Result<()>;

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

    pub fn open_tab_count(&self) -> usize {
        self.inner.lock().tabs.len()
    }
}

impl BrowserDriver for MockBrowserDriver {
    fn kind(&self) -> &'static str {
        "mock"
    }

    fn ensure_tab(&self, conv_id: &str, url: &str) -> Result<()> {
        let mut g = self.inner.lock();
        if !g.tabs.contains_key(conv_id) {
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
        if g.crash_once.remove(conv_id).unwrap_or(false) {
            anyhow::bail!("simulated WebView renderer crash");
        }
        let tab = g
            .tabs
            .get(conv_id)
            .ok_or_else(|| anyhow::anyhow!("tab not open: {conv_id}"))?;
        let logged_in = !g.login_wall;
        Ok(DomProbeResult {
            url: tab.url.clone(),
            title: "Gemini (Mock)".into(),
            logged_in,
            login_wall: g.login_wall,
            challenge_wall: g.challenge_wall,
            rate_limited: g.rate_limited,
            input_found: logged_in,
            send_found: logged_in,
            stop_found: false,
            mode_button_found: logged_in,
            response_count: tab.turn_count,
            latest_response_len: tab.last_response.len(),
            sidebar_chat_found: true,
            detected_remote_id: Some(tab.remote_id.clone()),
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
        let tab = g
            .tabs
            .get_mut(conv_id)
            .ok_or_else(|| anyhow::anyhow!("tab not found: {conv_id}"))?;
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

    fn real_delays(&self) -> bool {
        false
    }

    fn poll_interval(&self) -> Duration {
        Duration::from_millis(10)
    }
}

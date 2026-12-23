use crate::bridge_http::{
    generate_token, make_daemon_info, read_daemon_info, remove_daemon_info, write_daemon_info,
    BridgeClient, BridgeHttpServer,
};
use crate::bridge_js;
use crate::config::{AppConfig, HumanizeMode, SelectorOverrides, TypingPreset};
use crate::console_ui::CONSOLE_HTML;
use crate::drive::{
    build_webview_export_plan, decode_base64, encode_base64, ensure_artifact_subdir,
    save_webview_download, DriveCollector, WebViewDriveDownload, MAX_ATTACHMENT_BYTES,
};
use crate::driver::{BrowserDriver, ModeSwitchReport, PollResponse};
use crate::humanizer::humanize_prompt;
use crate::models::{DomProbeResult, DriveOutputMode, SubtaskSpec, TaskMode};
use crate::scheduler::Scheduler;
use crate::state::AppStore;
use crate::typing::{build_typing_plan, TypingStep};
use anyhow::{Context, Result};
use crossbeam_channel::{bounded, Sender};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use tao::dpi::{LogicalPosition, LogicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{Icon, Window, WindowBuilder};
use url::Url;
use wry::{
    BackgroundThrottlingPolicy, NewWindowResponse, PageLoadEvent, Rect, WebContext, WebView,
    WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows,
};

#[cfg(target_os = "windows")]
#[link(name = "user32")]
extern "system" {
    fn SetWindowPos(
        hwnd: *mut std::ffi::c_void,
        hwnd_insert_after: *mut std::ffi::c_void,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        flags: u32,
    ) -> i32;
}

const SWP_NOSIZE: u32 = 0x0001;
const SWP_NOMOVE: u32 = 0x0002;
const SWP_NOACTIVATE: u32 = 0x0010;
const HWND_TOP: *mut std::ffi::c_void = std::ptr::null_mut();
const HWND_BOTTOM: *mut std::ffi::c_void = std::ptr::without_provenance_mut(1);

/// Keep all live worker tabs logically visible (`put_IsVisible(TRUE)`) so Edge WebView2 never
/// freezes Gemini Task mode's Angular render/submit pipeline in background tabs. Inactive tabs
/// are ordered strictly behind the opaque `console_wv` (`HWND_BOTTOM`), while only the active
/// tab sits above `console_wv` (`HWND_TOP`) inside `viewport_rect` when split/focus view is open.
fn sync_tabs_layer(
    console_wv: &WebView,
    tabs: &HashMap<String, WebView>,
    active_tab_id: Option<&str>,
    viewport_visible: bool,
    viewport_rect: Rect,
) {
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
    for (id, wv) in tabs {
        let _ = wv.set_bounds(viewport_rect);
        let _ = wv.set_visible(true);
        let is_active = viewport_visible && active_tab_id == Some(id.as_str());
        if !is_active {
            let hwnd = wv.hwnd().0;
            unsafe {
                let _ = SetWindowPos(hwnd, HWND_BOTTOM, 0, 0, 0, 0, flags);
            }
        }
    }
    let console_hwnd = console_wv.hwnd().0;
    unsafe {
        let _ = SetWindowPos(console_hwnd, HWND_TOP, 0, 0, 0, 0, flags);
    }
    if viewport_visible {
        if let Some(aid) = active_tab_id {
            if let Some(wv) = tabs.get(aid) {
                let hwnd = wv.hwnd().0;
                unsafe {
                    let _ = SetWindowPos(hwnd, HWND_TOP, 0, 0, 0, 0, flags);
                }
            }
        }
    }
}

fn is_allowed_embedded_url(raw_url: &str) -> bool {
    let Ok(parsed) = Url::parse(raw_url.trim()) else {
        return false;
    };
    match parsed.scheme() {
        "http" | "https" => parsed.has_host(),
        "about" => true,
        _ => false,
    }
}

fn is_http_or_https_url(raw_url: &str) -> bool {
    Url::parse(raw_url.trim())
        .map(|u| matches!(u.scheme(), "http" | "https") && u.has_host())
        .unwrap_or(false)
}

#[allow(clippy::too_many_arguments)]
fn build_embedded_tab(
    web_context: &mut WebContext,
    window: &Window,
    conv_id: &str,
    url: &str,
    bounds: Rect,
    _visible: bool,
    proxy: EventLoopProxy<GuiEvent>,
    store: AppStore,
) -> std::result::Result<WebView, wry::Error> {
    let tab_id = conv_id.to_string();
    WebViewBuilder::new_with_web_context(web_context)
        .with_bounds(bounds)
        .with_visible(true)
        .with_background_throttling(BackgroundThrottlingPolicy::Disabled)
        .with_additional_browser_args(
            "--disable-backgrounding-occluded-windows --disable-renderer-backgrounding --disable-background-timer-throttling",
        )
        .with_url(url)
        .with_devtools(true)
        .with_navigation_handler(|nav_url| is_allowed_embedded_url(&nav_url))
        .with_new_window_req_handler(move |new_url, _features| {
            // Keep target="_blank" and popup links inside the embedded browser instead of escaping.
            if is_http_or_https_url(&new_url) {
                let _ = proxy.send_event(GuiEvent::NavigateTab {
                    conv_id: tab_id.clone(),
                    url: new_url,
                });
            } else if is_allowed_embedded_url(&new_url) {
                store.log(
                    "info",
                    "browser",
                    Some(&tab_id),
                    format!("Suppressed about: popup inside embedded tab: {new_url}"),
                );
            } else {
                store.log(
                    "warn",
                    "browser",
                    Some(&tab_id),
                    format!("Blocked disallowed new-window scheme: {new_url}"),
                );
            }
            NewWindowResponse::Deny
        })
        .build_as_child(window)
}

enum GuiEvent {
    EnsureTab {
        conv_id: String,
        url: String,
        reply: Sender<Result<()>>,
    },
    NavigateTab {
        conv_id: String,
        url: String,
    },
    CloseTab {
        conv_id: String,
        reply: Sender<Result<()>>,
    },
    FocusTab {
        conv_id: String,
        reply: Sender<Result<()>>,
    },
    EvalJs {
        conv_id: String,
        script: String,
        reply: Sender<Result<String>>,
    },
    EvalConsoleJs(String),
    ConsoleIpc(String),
    PushSnapshot,
    SetWindowVisible(bool),
    Shutdown,
}

#[derive(Clone)]
struct WryDriverHandle {
    proxy: EventLoopProxy<GuiEvent>,
}

impl WryDriverHandle {
    fn eval_json(&self, conv_id: &str, script: String) -> Result<Value> {
        let (tx, rx) = bounded(1);
        self.proxy
            .send_event(GuiEvent::EvalJs {
                conv_id: conv_id.to_string(),
                script,
                reply: tx,
            })
            .map_err(|_| anyhow::anyhow!("GUI event loop closed"))?;
        let raw = rx
            .recv_timeout(Duration::from_secs(15))
            .context("timed out waiting for WebView2 script response")??;
        // WebView2 evaluate_script_with_callback returns a JSON-encoded string when JS returns a string.
        let val: Value = serde_json::from_str(&raw).unwrap_or(Value::String(raw.clone()));
        if let Some(inner_str) = val.as_str() {
            Ok(serde_json::from_str(inner_str).unwrap_or(val))
        } else {
            Ok(val)
        }
    }
}

impl BrowserDriver for WryDriverHandle {
    fn kind(&self) -> &'static str {
        "webview2"
    }

    fn ensure_tab(&self, conv_id: &str, url: &str) -> Result<()> {
        let (tx, rx) = bounded(1);
        self.proxy
            .send_event(GuiEvent::EnsureTab {
                conv_id: conv_id.to_string(),
                url: url.to_string(),
                reply: tx,
            })
            .map_err(|_| anyhow::anyhow!("GUI event loop closed"))?;
        rx.recv_timeout(Duration::from_secs(15))
            .context("timed out creating embedded WebView2 tab")?
    }

    fn close_tab(&self, conv_id: &str) -> Result<()> {
        let (tx, rx) = bounded(1);
        self.proxy
            .send_event(GuiEvent::CloseTab {
                conv_id: conv_id.to_string(),
                reply: tx,
            })
            .map_err(|_| anyhow::anyhow!("GUI event loop closed"))?;
        rx.recv_timeout(Duration::from_secs(10))
            .context("timed out closing tab")?
    }

    fn focus_tab(&self, conv_id: &str) -> Result<()> {
        let (tx, rx) = bounded(1);
        self.proxy
            .send_event(GuiEvent::FocusTab {
                conv_id: conv_id.to_string(),
                reply: tx,
            })
            .map_err(|_| anyhow::anyhow!("GUI event loop closed"))?;
        rx.recv_timeout(Duration::from_secs(10))
            .context("timed out focusing tab")?
    }

    fn probe(
        &self,
        conv_id: &str,
        overrides: &SelectorOverrides,
        target_remote_id: Option<&str>,
    ) -> Result<DomProbeResult> {
        let v = self.eval_json(conv_id, bridge_js::js_probe_dom(overrides, target_remote_id))?;
        serde_json::from_value(v).context("parse DomProbeResult")
    }

    fn switch_mode(
        &self,
        conv_id: &str,
        overrides: &SelectorOverrides,
        mode: &TaskMode,
    ) -> Result<ModeSwitchReport> {
        let attempts = if *mode == TaskMode::Task { 10 } else { 1 };
        let mut last_note = String::from("mode check completed");
        for attempt in 0..attempts {
            let v = self.eval_json(conv_id, bridge_js::js_switch_mode(overrides, mode))?;
            if v.get("menu_opened").and_then(|x| x.as_bool()).unwrap_or(false) {
                thread::sleep(Duration::from_millis(380));
                let v2 = self.eval_json(conv_id, bridge_js::js_pick_open_menu_mode(mode))?;
                return Ok(ModeSwitchReport {
                    applied: v2.get("applied").and_then(|x| x.as_bool()).unwrap_or(false),
                    note: v2
                        .get("note")
                        .and_then(|x| x.as_str())
                        .unwrap_or("menu picker completed")
                        .to_string(),
                });
            }
            let applied = v.get("applied").and_then(|x| x.as_bool()).unwrap_or(false);
            let note = v
                .get("note")
                .and_then(|x| x.as_str())
                .unwrap_or("mode check completed")
                .to_string();
            if applied {
                if v.get("verify_task").and_then(|x| x.as_bool()).unwrap_or(false) {
                    let mut verified = false;
                    let mut ph = String::new();
                    let mut rph = String::new();
                    let mut mode_txt = String::new();
                    let mut toggle_active = false;
                    for _ in 0..10 {
                        thread::sleep(Duration::from_millis(350));
                        if let Ok(pr) = self.probe(conv_id, overrides, None) {
                            let ms = &pr.matched_selectors;
                            ph = ms
                                .get("composer_placeholder")
                                .and_then(|x| x.as_str())
                                .unwrap_or("")
                                .to_string();
                            rph = ms
                                .get("rich_placeholder")
                                .and_then(|x| x.as_str())
                                .unwrap_or("")
                                .to_string();
                            mode_txt = ms
                                .get("mode_text")
                                .and_then(|x| x.as_str())
                                .unwrap_or("")
                                .to_string();
                            toggle_active = ms
                                .get("task_toggle_active")
                                .and_then(|x| x.as_bool())
                                .unwrap_or(false);
                            let combined = format!("{ph} {rph}");
                            if toggle_active
                                || combined.contains("描述任务")
                                || combined.to_ascii_lowercase().contains("describe")
                                || combined.to_ascii_lowercase().contains("task")
                            {
                                verified = true;
                                break;
                            }
                        }
                    }
                    let final_note = if verified {
                        format!(
                            "{note} [verified placeholder='{ph}' toggle_active={toggle_active} mode='{mode_txt}']"
                        )
                    } else {
                        format!(
                            "{note} [unverified: placeholder='{ph}' rich='{rph}' toggle_active={toggle_active} mode='{mode_txt}']"
                        )
                    };
                    return Ok(ModeSwitchReport {
                        applied: verified,
                        note: final_note,
                    });
                }
                if v.get("needs_settle").and_then(|x| x.as_bool()).unwrap_or(false) {
                    thread::sleep(Duration::from_millis(1200));
                }
                return Ok(ModeSwitchReport { applied: true, note });
            }
            last_note = note;
            if v.get("retryable").and_then(|x| x.as_bool()).unwrap_or(false)
                && attempt + 1 < attempts
            {
                thread::sleep(Duration::from_millis(650));
                continue;
            }
            break;
        }
        Ok(ModeSwitchReport {
            applied: false,
            note: last_note,
        })
    }

    fn focus_input(&self, conv_id: &str, overrides: &SelectorOverrides) -> Result<()> {
        let v = self.eval_json(conv_id, bridge_js::js_focus_input(overrides))?;
        if !v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) {
            let err = v
                .get("error")
                .and_then(|x| x.as_str())
                .unwrap_or("focus_input failed");
            anyhow::bail!("{err}");
        }
        Ok(())
    }

    fn run_typing_step(
        &self,
        conv_id: &str,
        overrides: &SelectorOverrides,
        step: &TypingStep,
    ) -> Result<()> {
        let v = self.eval_json(conv_id, bridge_js::js_typing_step(overrides, step))?;
        if !v.get("ok").and_then(|x| x.as_bool()).unwrap_or(true) {
            let err = v
                .get("error")
                .and_then(|x| x.as_str())
                .unwrap_or("typing step failed");
            anyhow::bail!("{err}");
        }
        Ok(())
    }

    fn read_input_text(&self, conv_id: &str, overrides: &SelectorOverrides) -> Result<String> {
        let v = self.eval_json(conv_id, bridge_js::js_read_input_text(overrides))?;
        Ok(v.get("text")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string())
    }

    fn sync_input_exact(
        &self,
        conv_id: &str,
        overrides: &SelectorOverrides,
        text: &str,
    ) -> Result<()> {
        let v = self.eval_json(conv_id, bridge_js::js_sync_input_exact(overrides, text))?;
        if !v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) {
            let err = v
                .get("error")
                .and_then(|x| x.as_str())
                .unwrap_or("sync_input_exact failed");
            anyhow::bail!("{err}");
        }
        Ok(())
    }

    fn submit(&self, conv_id: &str, overrides: &SelectorOverrides) -> Result<()> {
        let v = self.eval_json(conv_id, bridge_js::js_submit(overrides))?;
        if !v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) {
            let err = v
                .get("error")
                .and_then(|x| x.as_str())
                .unwrap_or("submit failed");
            anyhow::bail!("{err}");
        }
        Ok(())
    }

    fn poll_response(&self, conv_id: &str, overrides: &SelectorOverrides) -> Result<PollResponse> {
        let v = self.eval_json(conv_id, bridge_js::js_poll_response(overrides))?;
        serde_json::from_value(v).context("parse PollResponse")
    }

    fn delete_remote_chat(&self, conv_id: &str, remote_id: &str) -> Result<()> {
        let mut last_err = String::new();
        let mut opened = false;
        for _ in 0..5 {
            let v1 = self.eval_json(conv_id, bridge_js::js_open_delete_menu(remote_id))?;
            if v1.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) {
                opened = true;
                break;
            }
            last_err = v1
                .get("error")
                .and_then(|x| x.as_str())
                .unwrap_or("failed to open delete menu")
                .to_string();
            thread::sleep(Duration::from_millis(350));
        }
        if !opened {
            anyhow::bail!("{last_err}");
        }

        let mut clicked = false;
        for _ in 0..5 {
            thread::sleep(Duration::from_millis(250));
            let v2 = self.eval_json(conv_id, bridge_js::js_click_delete_option())?;
            if v2.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) {
                clicked = true;
                break;
            }
            last_err = v2
                .get("error")
                .and_then(|x| x.as_str())
                .unwrap_or("failed to click delete option")
                .to_string();
        }
        if !clicked {
            anyhow::bail!("{last_err}");
        }

        let mut confirmed = false;
        for _ in 0..5 {
            thread::sleep(Duration::from_millis(250));
            let v3 = self.eval_json(conv_id, bridge_js::js_confirm_delete_dialog())?;
            if v3.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) {
                confirmed = true;
                break;
            }
            last_err = v3
                .get("error")
                .and_then(|x| x.as_str())
                .unwrap_or("failed to confirm delete dialog")
                .to_string();
        }
        if !confirmed {
            anyhow::bail!("{last_err}");
        }

        for _ in 0..10 {
            thread::sleep(Duration::from_millis(500));
            let v4 = self.eval_json(conv_id, bridge_js::js_verify_chat_deleted(remote_id))?;
            if v4.get("deleted").and_then(|x| x.as_bool()).unwrap_or(false) {
                return Ok(());
            }
        }
        anyhow::bail!("remote chat {remote_id} still visible in sidebar after delete confirm");
    }

    fn fetch_drive_via_webview(
        &self,
        url_or_id: &str,
        export_format: Option<&str>,
    ) -> Result<WebViewDriveDownload> {
        let plan = build_webview_export_plan(url_or_id, export_format)?;
        let tab_id = "__drive__";
        self.ensure_tab(tab_id, &plan.origin_page_url)?;
        self.proxy
            .send_event(GuiEvent::NavigateTab {
                conv_id: tab_id.to_string(),
                url: plan.origin_page_url.clone(),
            })
            .map_err(|_| anyhow::anyhow!("GUI event loop closed"))?;

        // Wait briefly for the same-origin Google Docs/Drive page to load cookies & DOM.
        let mut ready = false;
        for _ in 0..20 {
            thread::sleep(Duration::from_millis(450));
            if let Ok(v) = self.eval_json(
                tab_id,
                "JSON.stringify({ url: String(location.href || ''), rs: document.readyState })"
                    .to_string(),
            ) {
                let u = v.get("url").and_then(|x| x.as_str()).unwrap_or("");
                let rs = v.get("rs").and_then(|x| x.as_str()).unwrap_or("");
                if u.contains("accounts.google.com") || u.contains("/ServiceLogin") {
                    anyhow::bail!(
                        "Google sign-in required in embedded browser to collect Drive artifact"
                    );
                }
                let on_docs = u.contains("docs.google.com");
                let on_drive = u.contains("drive.google.com");
                if (on_docs || on_drive) && (rs == "interactive" || rs == "complete") {
                    ready = true;
                    break;
                }
            }
        }
        if !ready {
            anyhow::bail!("timed out loading Google Drive/Docs page inside embedded browser");
        }

        // Kick off same-origin fetch() and poll for base64 payload.
        let req_id = uuid::Uuid::new_v4().simple().to_string();
        let start = self.eval_json(tab_id, bridge_js::js_start_drive_fetch(&req_id, &plan.export_url))?;
        if !start.get("started").and_then(|x| x.as_bool()).unwrap_or(false) {
            anyhow::bail!("failed to start WebView2 Drive fetch");
        }

        let mut fetch_err = None;
        for _ in 0..60 {
            thread::sleep(Duration::from_millis(350));
            let res = self.eval_json(tab_id, bridge_js::js_poll_drive_fetch(&req_id))?;
            match res.get("status").and_then(|x| x.as_str()).unwrap_or("") {
                "pending" => continue,
                "done" => {
                    let b64 = res.get("base64").and_then(|x| x.as_str()).unwrap_or("");
                    let ct = res
                        .get("content_type")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string();
                    let title = res
                        .get("title")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string();
                    let final_url = res
                        .get("final_url")
                        .and_then(|x| x.as_str())
                        .unwrap_or(&plan.export_url)
                        .to_string();
                    let bytes = decode_base64(b64)?;
                    if bytes.is_empty() {
                        fetch_err = Some(anyhow::anyhow!("empty response body from Google export"));
                        break;
                    }
                    // Reject accidental HTML login wall returned with HTTP 200 on binary/text export.
                    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]).to_ascii_lowercase();
                    if (plan.ext != "html")
                        && ct.contains("text/html")
                        && (head.contains("accounts.google.com") || head.contains("servicelogin"))
                    {
                        anyhow::bail!("Google sign-in page returned while exporting Drive file");
                    }
                    return Ok(WebViewDriveDownload {
                        file_id: plan.file_id,
                        title,
                        mime_type: if ct.is_empty() { plan.mime_type } else { ct },
                        web_url: final_url,
                        export_format: plan.export_format,
                        ext: plan.ext,
                        bytes,
                    });
                }
                "error" => {
                    let e = res
                        .get("error")
                        .and_then(|x| x.as_str())
                        .unwrap_or("unknown fetch error");
                    fetch_err = Some(anyhow::anyhow!("{e}"));
                    break;
                }
                _ => {
                    fetch_err = Some(anyhow::anyhow!("unexpected WebView2 Drive fetch payload"));
                    break;
                }
            }
        }

        // Fallback: read rendered text directly from Docs /mobilebasic or Sheets /htmlview page if CORS blocked /export.
        if plan.fallback_page_url.is_some() {
            if let Ok(fb) = self.eval_json(tab_id, bridge_js::js_read_gdoc_fallback()) {
                if fb.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) {
                    let text = fb.get("text").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    if !text.trim().is_empty() {
                        let title = fb.get("title").and_then(|x| x.as_str()).unwrap_or("").to_string();
                        let fb_url = fb
                            .get("url")
                            .and_then(|x| x.as_str())
                            .unwrap_or(&plan.origin_page_url)
                            .to_string();
                        return Ok(WebViewDriveDownload {
                            file_id: plan.file_id,
                            title,
                            mime_type: "text/plain; charset=utf-8".to_string(),
                            web_url: fb_url,
                            export_format: Some("txt".to_string()),
                            ext: "txt".to_string(),
                            bytes: text.into_bytes(),
                        });
                    }
                }
            }
        }

        Err(fetch_err.unwrap_or_else(|| anyhow::anyhow!("timed out waiting for WebView2 Drive export")))
    }

    fn set_window_visible(&self, visible: bool) -> Result<()> {
        self.proxy
            .send_event(GuiEvent::SetWindowVisible(visible))
            .map_err(|_| anyhow::anyhow!("GUI event loop closed"))
    }

    fn request_shutdown(&self) -> Result<()> {
        self.proxy
            .send_event(GuiEvent::Shutdown)
            .map_err(|_| anyhow::anyhow!("GUI event loop closed"))
    }

    fn attach_file(
        &self,
        conv_id: &str,
        overrides: &SelectorOverrides,
        filename: &str,
        mime_type: &str,
        bytes: &[u8],
    ) -> Result<String> {
        if bytes.is_empty() {
            anyhow::bail!("attachment '{filename}' is empty");
        }
        if bytes.len() > MAX_ATTACHMENT_BYTES {
            anyhow::bail!(
                "attachment '{filename}' exceeds 16 MB limit ({} bytes)",
                bytes.len()
            );
        }
        let b64 = encode_base64(bytes);
        let before_val = self.eval_json(conv_id, bridge_js::js_count_attachments(overrides))?;
        let before = before_val
            .get("count")
            .and_then(|x| x.as_u64())
            .unwrap_or(0);

        let mut last_err = String::new();
        for tier in ["paste", "drop", "file_input"] {
            let res = self.eval_json(
                conv_id,
                bridge_js::js_attach_file(overrides, filename, mime_type, &b64, tier),
            )?;
            if !res.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) {
                last_err = res
                    .get("error")
                    .and_then(|x| x.as_str())
                    .unwrap_or("attach script failed")
                    .to_string();
                continue;
            }
            let method = res
                .get("method")
                .and_then(|x| x.as_str())
                .unwrap_or(tier)
                .to_string();

            // Wait up to ~2.4s to verify Gemini Web accepted the file (preview chip count rose or upload started).
            let mut accepted = false;
            for _ in 0..8 {
                thread::sleep(Duration::from_millis(300));
                if let Ok(st) = self.eval_json(conv_id, bridge_js::js_count_attachments(overrides)) {
                    let count = st.get("count").and_then(|x| x.as_u64()).unwrap_or(0);
                    let busy = st.get("busy").and_then(|x| x.as_bool()).unwrap_or(false);
                    if count > before || busy {
                        accepted = true;
                        break;
                    }
                }
            }
            if !accepted {
                last_err = format!("'{method}' dispatched but no attachment preview appeared");
                continue;
            }

            // Wait up to 20s for upload progress bar to finish before typing/submitting.
            for _ in 0..40 {
                if let Ok(st) = self.eval_json(conv_id, bridge_js::js_count_attachments(overrides)) {
                    let busy = st.get("busy").and_then(|x| x.as_bool()).unwrap_or(false);
                    if !busy {
                        break;
                    }
                }
                thread::sleep(Duration::from_millis(500));
            }
            return Ok(method);
        }
        anyhow::bail!("failed to attach '{filename}': {last_err}")
    }
}

/// Procedurally rasterize a crisp SDF vector diamond-star + orbital ring icon (64x64 RGBA).
fn build_vector_icon() -> Option<Icon> {
    let size = 64usize;
    let mut rgba = vec![0u8; size * size * 4];
    for y in 0..size {
        for x in 0..size {
            let nx = (x as f32 + 0.5) / size as f32 * 2.0 - 1.0;
            let ny = (y as f32 + 0.5) / size as f32 * 2.0 - 1.0;
            let idx = (y * size + x) * 4;
            let r_box = (nx.abs() - 0.82).max(ny.abs() - 0.82);
            if r_box > 0.14 {
                continue;
            }
            // Background rounded slate square
            let mut r = 10.0f32;
            let mut g = 18.0f32;
            let mut b = 34.0f32;
            let a = 255.0f32;

            // Orbital ring
            let rad = (nx * nx + ny * ny).sqrt();
            let ring = (rad - 0.68).abs();
            if ring < 0.045 {
                let k = (1.0 - ring / 0.045).clamp(0.0, 1.0) * 0.55;
                r = r * (1.0 - k) + 56.0 * k;
                g = g * (1.0 - k) + 189.0 * k;
                b = b * (1.0 - k) + 248.0 * k;
            }

            // 4-point Gemini astroid star: |x|^0.62 + |y|^0.62 <= 0.72
            let star_d = nx.abs().powf(0.62) + ny.abs().powf(0.62);
            if star_d < 0.72 {
                let t = ((nx + ny + 1.0) * 0.5).clamp(0.0, 1.0);
                let sr = 56.0 * (1.0 - t) + 167.0 * t;
                let sg = 189.0 * (1.0 - t) + 139.0 * t;
                let sb = 248.0 * (1.0 - t) + 250.0 * t;
                let edge = ((0.72 - star_d) / 0.08).clamp(0.0, 1.0);
                r = r * (1.0 - edge) + sr * edge;
                g = g * (1.0 - edge) + sg * edge;
                b = b * (1.0 - edge) + sb * edge;
            }

            rgba[idx] = r as u8;
            rgba[idx + 1] = g as u8;
            rgba[idx + 2] = b as u8;
            rgba[idx + 3] = a as u8;
        }
    }
    Icon::from_rgba(rgba, size as u32, size as u32).ok()
}

pub fn run_gui(cfg: AppConfig, start_hidden: bool) -> Result<()> {
    // Single-process ownership over the shared WebView2 profile folder:
    // if a daemon is already running and the user launches `gui`, simply reveal its console window!
    if let Some(existing) = read_daemon_info(&cfg.data_dir) {
        let client = BridgeClient::from_daemon_info(&existing);
        if client.get("/api/health").is_ok() {
            if !start_hidden {
                let _ = client.post("/api/window", &json!({ "visible": true }));
                eprintln!(
                    "gemini-web-mcp daemon already running at http://{}:{} (pid {}); revealed console GUI",
                    existing.host, existing.port, existing.pid
                );
            } else {
                eprintln!(
                    "gemini-web-mcp hidden daemon already running at http://{}:{} (pid {})",
                    existing.host, existing.port, existing.pid
                );
            }
            return Ok(());
        }
    }

    let store = AppStore::new(cfg.clone(), "webview2")?;
    let (drive_ok, drive_ver) = DriveCollector::new(cfg.drive.clone()).probe_version();
    store.set_drive_status(drive_ok, drive_ver);

    let event_loop = EventLoopBuilder::<GuiEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let driver: Arc<dyn BrowserDriver> = Arc::new(WryDriverHandle {
        proxy: proxy.clone(),
    });
    let scheduler = Scheduler::new(store.clone(), driver);
    scheduler.start();

    let token = generate_token();
    let http_server = BridgeHttpServer::start(
        scheduler.clone(),
        &cfg.bridge_host,
        cfg.bridge_port,
        token.clone(),
    )?;
    let bridge_port = http_server.port();
    write_daemon_info(
        &cfg.data_dir,
        &make_daemon_info(&cfg, bridge_port, token, "webview2"),
    )?;

    let mut win_builder = WindowBuilder::new()
        .with_title("Gemini Web MCP · 矢量控制台 & 内置浏览器")
        .with_inner_size(LogicalSize::new(1420.0, 880.0))
        .with_min_inner_size(LogicalSize::new(1024.0, 680.0))
        .with_visible(!start_hidden);
    if let Some(icon) = build_vector_icon() {
        win_builder = win_builder.with_window_icon(Some(icon));
    }
    let window = win_builder.build(&event_loop).context("create native window")?;

    // Separate persistent profile for the vector console UI (prevents WebView2 leaking folders next to the exe),
    // and a shared persistent profile so signing in once covers ALL parallel Gemini conversation tabs.
    let console_profile_dir = cfg.data_dir.join("console-profile");
    let _ = std::fs::create_dir_all(&console_profile_dir);
    let mut console_context = WebContext::new(Some(console_profile_dir));
    let mut web_context = WebContext::new(Some(cfg.profile_dir.clone()));

    let init_size = window.inner_size().to_logical::<u32>(window.scale_factor());
    let ipc_proxy = proxy.clone();
    let load_proxy = proxy.clone();
    let console_wv = WebViewBuilder::new_with_web_context(&mut console_context)
        .with_bounds(Rect {
            position: LogicalPosition::new(0, 0).into(),
            size: LogicalSize::new(init_size.width, init_size.height).into(),
        })
        .with_custom_protocol("gwm".into(), |_id, req| {
            let path = req.uri().path();
            if path == "/" || path == "/index.html" || path.is_empty() {
                wry::http::Response::builder()
                    .status(200)
                    .header("Content-Type", "text/html; charset=utf-8")
                    .header("Cache-Control", "no-store")
                    .body(Cow::Borrowed(CONSOLE_HTML.as_bytes()))
                    .unwrap()
            } else {
                wry::http::Response::builder()
                    .status(404)
                    .header("Content-Type", "text/plain; charset=utf-8")
                    .body(Cow::Borrowed(&b"Not Found"[..]))
                    .unwrap()
            }
        })
        .with_url("gwm://localhost/")
        .with_navigation_handler(|nav_url| {
            let u = nav_url.to_ascii_lowercase();
            u.starts_with("gwm://")
                || u.starts_with("http://gwm.localhost")
                || u.starts_with("https://gwm.localhost")
                || u == "about:blank"
        })
        .with_new_window_req_handler(|_url, _features| NewWindowResponse::Deny)
        .with_on_page_load_handler(move |ev, _url| {
            if matches!(ev, PageLoadEvent::Finished) {
                let _ = load_proxy.send_event(GuiEvent::PushSnapshot);
            }
        })
        .with_devtools(true)
        .with_ipc_handler(move |req| {
            let _ = ipc_proxy.send_event(GuiEvent::ConsoleIpc(req.body().to_string()));
        })
        .build_as_child(&window)
        .context("build vector console WebView")?;

    if start_hidden {
        window.set_visible(false);
    }

    // Reactive snapshot push thread so console stays live even while background workers progress.
    let ui_watch_stop = Arc::new(AtomicBool::new(false));
    {
        let stop_flag = ui_watch_stop.clone();
        let watch_store = store.clone();
        let watch_proxy = proxy.clone();
        thread::Builder::new()
            .name("gwm-ui-watch".into())
            .spawn(move || {
                let mut last_rev = 0u64;
                while !stop_flag.load(Ordering::SeqCst) {
                    let rev = watch_store.revision();
                    if rev != last_rev {
                        last_rev = rev;
                        if watch_proxy.send_event(GuiEvent::PushSnapshot).is_err() {
                            break;
                        }
                    }
                    thread::sleep(Duration::from_millis(250));
                }
            })
            .ok();
    }

    let mut tabs: HashMap<String, WebView> = HashMap::new();
    let mut viewport_rect = Rect {
        position: LogicalPosition::new(450, 88).into(),
        size: LogicalSize::new(960, 780).into(),
    };
    let mut viewport_visible = false;
    let mut active_tab_id: Option<String> = None;
    let data_dir_cleanup = cfg.data_dir.clone();

    let push_snapshot = move |cwv: &WebView, st: &AppStore, port: u16| {
        let snap = st.snapshot(port);
        if let Ok(json_s) = serde_json::to_string(&snap) {
            let _ = cwv.evaluate_script(&format!("window.__gwmUpdate && window.__gwmUpdate({json_s});"));
        }
    };

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::WindowEvent { event, .. } => match event {
                WindowEvent::Resized(new_phys) => {
                    let logical = new_phys.to_logical::<u32>(window.scale_factor());
                    let _ = console_wv.set_bounds(Rect {
                        position: LogicalPosition::new(0, 0).into(),
                        size: LogicalSize::new(logical.width, logical.height).into(),
                    });
                    if viewport_visible {
                        let _ = console_wv.evaluate_script("typeof syncBrowserBounds === 'function' && syncBrowserBounds();");
                    }
                }
                WindowEvent::ScaleFactorChanged {
                    scale_factor,
                    new_inner_size,
                } => {
                    let logical = new_inner_size.to_logical::<u32>(scale_factor);
                    let _ = console_wv.set_bounds(Rect {
                        position: LogicalPosition::new(0, 0).into(),
                        size: LogicalSize::new(logical.width, logical.height).into(),
                    });
                    if viewport_visible {
                        let _ = console_wv.evaluate_script("typeof syncBrowserBounds === 'function' && syncBrowserBounds();");
                    }
                }
                WindowEvent::CloseRequested => {
                    // Closing the optional GUI hides it back to the background so active MCP agents keep running.
                    // Use `cli shutdown` or Settings -> "退出后台服务" to stop the daemon cleanly.
                    window.set_visible(false);
                    store.log(
                        "info",
                        "gui",
                        None,
                        "Console GUI hidden to background; daemon remains active for MCP/CLI agents",
                    );
                }
                _ => {}
            },
            Event::UserEvent(ev) => match ev {
                GuiEvent::EnsureTab { conv_id, url, reply } => {
                    if tabs.contains_key(&conv_id) {
                        let _ = reply.send(Ok(()));
                        return;
                    }
                    let res = build_embedded_tab(
                        &mut web_context,
                        &window,
                        &conv_id,
                        &url,
                        viewport_rect,
                        true,
                        proxy.clone(),
                        store.clone(),
                    );
                    match res {
                        Ok(wv) => {
                            tabs.insert(conv_id, wv);
                            sync_tabs_layer(
                                &console_wv,
                                &tabs,
                                active_tab_id.as_deref(),
                                viewport_visible,
                                viewport_rect,
                            );
                            let _ = reply.send(Ok(()));
                        }
                        Err(e) => {
                            let _ = reply.send(Err(anyhow::anyhow!("WebView2 create error: {e}")));
                        }
                    }
                }
                GuiEvent::NavigateTab { conv_id, url } => {
                    if is_allowed_embedded_url(&url) {
                        if let Some(wv) = tabs.get(&conv_id) {
                            let _ = wv.load_url(&url);
                            store.log(
                                "info",
                                "browser",
                                Some(&conv_id),
                                format!("Opened new-window URL inside embedded tab: {url}"),
                            );
                        }
                    }
                }
                GuiEvent::CloseTab { conv_id, reply } => {
                    tabs.remove(&conv_id);
                    if active_tab_id.as_deref() == Some(conv_id.as_str()) {
                        active_tab_id = None;
                    }
                    sync_tabs_layer(
                        &console_wv,
                        &tabs,
                        active_tab_id.as_deref(),
                        viewport_visible,
                        viewport_rect,
                    );
                    let _ = reply.send(Ok(()));
                }
                GuiEvent::FocusTab { conv_id, reply } => {
                    active_tab_id = Some(conv_id.clone());
                    store.set_active_conv(Some(conv_id.clone()));
                    // Explicitly focusing a tab (e.g. login / inspection) reveals the console window.
                    window.set_visible(true);
                    window.set_minimized(false);
                    window.set_focus();
                    // Ensure external MCP/CLI focus requests reveal the embedded browser pane if hidden.
                    let _ = console_wv.evaluate_script(
                        "if (typeof setView === 'function' && view !== 'split' && view !== 'focus') setView('split');",
                    );
                    sync_tabs_layer(
                        &console_wv,
                        &tabs,
                        active_tab_id.as_deref(),
                        viewport_visible,
                        viewport_rect,
                    );
                    push_snapshot(&console_wv, &store, bridge_port);
                    let _ = reply.send(Ok(()));
                }
                GuiEvent::SetWindowVisible(vis) => {
                    window.set_visible(vis);
                    if vis {
                        window.set_minimized(false);
                        window.set_focus();
                        let logical = window.inner_size().to_logical::<u32>(window.scale_factor());
                        let _ = console_wv.set_bounds(Rect {
                            position: LogicalPosition::new(0, 0).into(),
                            size: LogicalSize::new(logical.width, logical.height).into(),
                        });
                        if viewport_visible {
                            let _ = console_wv.evaluate_script("typeof syncBrowserBounds === 'function' && syncBrowserBounds();");
                        }
                        sync_tabs_layer(
                            &console_wv,
                            &tabs,
                            active_tab_id.as_deref(),
                            viewport_visible,
                            viewport_rect,
                        );
                        push_snapshot(&console_wv, &store, bridge_port);
                    }
                }
                GuiEvent::Shutdown => {
                    ui_watch_stop.store(true, Ordering::SeqCst);
                    scheduler.stop();
                    http_server.stop();
                    remove_daemon_info(&data_dir_cleanup);
                    *control_flow = ControlFlow::Exit;
                }
                GuiEvent::EvalJs { conv_id, script, reply } => {
                    if let Some(wv) = tabs.get(&conv_id) {
                        let r = reply.clone();
                        let err = wv.evaluate_script_with_callback(&script, move |res| {
                            let _ = r.send(Ok(res));
                        });
                        if let Err(e) = err {
                            let _ = reply.send(Err(anyhow::anyhow!("eval error: {e}")));
                        }
                    } else {
                        let _ = reply.send(Err(anyhow::anyhow!("tab not found: {conv_id}")));
                    }
                }
                GuiEvent::EvalConsoleJs(script) => {
                    let _ = console_wv.evaluate_script(&script);
                }
                GuiEvent::PushSnapshot => {
                    push_snapshot(&console_wv, &store, bridge_port);
                }
                GuiEvent::ConsoleIpc(raw) => {
                    let msg: Value = match serde_json::from_str(&raw) {
                        Ok(v) => v,
                        Err(_) => return,
                    };
                    let typ = msg.get("type").and_then(|x| x.as_str()).unwrap_or("");
                    match typ {
                        "refresh" => {
                            push_snapshot(&console_wv, &store, bridge_port);
                        }
                        "hide_window" => {
                            window.set_visible(false);
                        }
                        "shutdown_daemon" => {
                            ui_watch_stop.store(true, Ordering::SeqCst);
                            scheduler.stop();
                            http_server.stop();
                            remove_daemon_info(&data_dir_cleanup);
                            *control_flow = ControlFlow::Exit;
                        }
                        "layout_viewport" => {
                            let vis = msg.get("visible").and_then(|x| x.as_bool()).unwrap_or(false);
                            let x = msg.get("x").and_then(|x| x.as_i64()).unwrap_or(0) as i32;
                            let y = msg.get("y").and_then(|x| x.as_i64()).unwrap_or(0) as i32;
                            let w = msg.get("width").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
                            let h = msg.get("height").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
                            viewport_visible = vis && w > 40 && h > 40;
                            if w > 0 && h > 0 {
                                viewport_rect = Rect {
                                    position: LogicalPosition::new(x, y).into(),
                                    size: LogicalSize::new(w, h).into(),
                                };
                            }
                            sync_tabs_layer(
                                &console_wv,
                                &tabs,
                                active_tab_id.as_deref(),
                                viewport_visible,
                                viewport_rect,
                            );
                        }
                        "client_error" => {
                            let err_msg = msg
                                .get("message")
                                .and_then(|x| x.as_str())
                                .unwrap_or("unknown console JS error");
                            store.log("error", "ui", None, format!("Console UI JS error: {err_msg}"));
                            eprintln!("[console-ui error] {err_msg}");
                        }
                        "nav_back" => {
                            if let Some(cid) = active_tab_id.as_deref() {
                                if let Some(wv) = tabs.get(cid) {
                                    let _ = wv.evaluate_script("history.back();");
                                }
                            }
                        }
                        "nav_reload" => {
                            if let Some(cid) = active_tab_id.as_deref() {
                                if let Some(wv) = tabs.get(cid) {
                                    let _ = wv.evaluate_script("location.reload();");
                                }
                            }
                        }
                        "nav_home" => {
                            let cid = active_tab_id.clone().unwrap_or_else(|| "__login__".to_string());
                            let target_url = if cid == "__login__" {
                                store.config().gemini_base_url
                            } else {
                                store
                                    .get_conversation(&cid)
                                    .map(|r| r.gemini_url)
                                    .unwrap_or_else(|| store.config().gemini_base_url)
                            };
                            if let Some(wv) = tabs.get(&cid) {
                                if is_allowed_embedded_url(&target_url) {
                                    let _ = wv.load_url(&target_url);
                                }
                            }
                        }
                        "focus" => {
                            let cid = msg
                                .get("conv_id")
                                .and_then(|x| x.as_str())
                                .unwrap_or("__login__")
                                .to_string();
                            let url = if cid == "__login__" {
                                store.config().gemini_base_url
                            } else {
                                store
                                    .get_conversation(&cid)
                                    .map(|r| r.gemini_url)
                                    .unwrap_or_else(|| store.config().gemini_base_url)
                            };
                            if !tabs.contains_key(&cid) {
                                match build_embedded_tab(
                                    &mut web_context,
                                    &window,
                                    &cid,
                                    &url,
                                    viewport_rect,
                                    viewport_visible,
                                    proxy.clone(),
                                    store.clone(),
                                ) {
                                    Ok(wv) => {
                                        tabs.insert(cid.clone(), wv);
                                    }
                                    Err(e) => {
                                        let lit = serde_json::to_string(&format!("打开内置页面失败: {e}")).unwrap_or_default();
                                        let _ = console_wv.evaluate_script(&format!("window.__gwmToast && window.__gwmToast({lit});"));
                                    }
                                }
                            }
                            active_tab_id = Some(cid.clone());
                            store.set_active_conv(Some(cid.clone()));
                            sync_tabs_layer(
                                &console_wv,
                                &tabs,
                                active_tab_id.as_deref(),
                                viewport_visible,
                                viewport_rect,
                            );
                            push_snapshot(&console_wv, &store, bridge_port);
                        }
                        "submit_subtask" => {
                            let res = serde_json::from_value::<SubtaskSpec>(msg)
                                .map_err(anyhow::Error::from)
                                .and_then(|spec| {
                                    let rec = scheduler.enqueue_subtask(spec)?;
                                    scheduler.tick();
                                    Ok(rec)
                                });
                            match res {
                                Ok(rec) => {
                                    let msg_lit = serde_json::to_string(&format!("已加入并行队列: {}", rec.title)).unwrap_or_default();
                                    let _ = console_wv.evaluate_script(&format!(
                                        "window.__gwmSubmitResult && window.__gwmSubmitResult(true, {msg_lit});"
                                    ));
                                }
                                Err(e) => {
                                    let msg_lit = serde_json::to_string(&format!("派发失败: {e}")).unwrap_or_default();
                                    let _ = console_wv.evaluate_script(&format!(
                                        "window.__gwmSubmitResult && window.__gwmSubmitResult(false, {msg_lit});"
                                    ));
                                }
                            }
                            push_snapshot(&console_wv, &store, bridge_port);
                        }
                        "followup" => {
                            let cid = msg.get("conv_id").and_then(|x| x.as_str()).unwrap_or("");
                            let prompt = msg.get("prompt").and_then(|x| x.as_str()).unwrap_or("");
                            match scheduler.enqueue_followup(cid, prompt.to_string(), None, Some(true), None, None, Vec::new()) {
                                Ok(_) => {
                                    let lit = serde_json::to_string("追问已发送/排队").unwrap_or_default();
                                    let _ = console_wv.evaluate_script(&format!("window.__gwmToast && window.__gwmToast({lit});"));
                                }
                                Err(e) => {
                                    let lit = serde_json::to_string(&format!("追问失败: {e}")).unwrap_or_default();
                                    let _ = console_wv.evaluate_script(&format!("window.__gwmToast && window.__gwmToast({lit});"));
                                }
                            }
                            push_snapshot(&console_wv, &store, bridge_port);
                        }
                        "collect" => {
                            if let Some(cid) = msg.get("conv_id").and_then(|x| x.as_str()) {
                                let s = scheduler.clone();
                                let cid_s = cid.to_string();
                                let p = proxy.clone();
                                thread::spawn(move || {
                                    let toast = match s.collect_now(&cid_s) {
                                        Ok(rec) => format!("已手动采集 {} 字符", rec.latest_response.chars().count()),
                                        Err(e) => format!("采集失败: {e}"),
                                    };
                                    let lit = serde_json::to_string(&toast).unwrap_or_default();
                                    let _ = p.send_event(GuiEvent::EvalConsoleJs(format!(
                                        "window.__gwmToast && window.__gwmToast({lit});"
                                    )));
                                    let _ = p.send_event(GuiEvent::PushSnapshot);
                                });
                            }
                        }
                        "policy" => {
                            if let (Some(cid), Some(keep)) = (
                                msg.get("conv_id").and_then(|x| x.as_str()),
                                msg.get("keep_context").and_then(|x| x.as_bool()),
                            ) {
                                match scheduler.set_context_policy(cid, keep, None) {
                                    Ok(_) => {
                                        let lit = serde_json::to_string(if keep { "已设为保留上下文" } else { "已设为完成后可删" }).unwrap_or_default();
                                        let _ = console_wv.evaluate_script(&format!("window.__gwmToast && window.__gwmToast({lit});"));
                                    }
                                    Err(e) => {
                                        let lit = serde_json::to_string(&format!("策略更新失败: {e}")).unwrap_or_default();
                                        let _ = console_wv.evaluate_script(&format!("window.__gwmToast && window.__gwmToast({lit});"));
                                    }
                                }
                            }
                            push_snapshot(&console_wv, &store, bridge_port);
                        }
                        "delete" => {
                            if let Some(cid) = msg.get("conv_id").and_then(|x| x.as_str()) {
                                let s = scheduler.clone();
                                let cid_s = cid.to_string();
                                let p = proxy.clone();
                                thread::spawn(move || {
                                    let toast = match s.delete_conversation(&cid_s, false, false) {
                                        Ok(_) => "远端对话已删除并释放槽位".to_string(),
                                        Err(e) => format!("删除远端失败: {e}"),
                                    };
                                    let lit = serde_json::to_string(&toast).unwrap_or_default();
                                    let _ = p.send_event(GuiEvent::EvalConsoleJs(format!(
                                        "window.__gwmToast && window.__gwmToast({lit});"
                                    )));
                                    let _ = p.send_event(GuiEvent::PushSnapshot);
                                });
                            }
                        }
                        "probe" => {
                            let cid = store
                                .active_conv_id()
                                .unwrap_or_else(|| "__login__".to_string());
                            let cfg_now = store.config();
                            let d = scheduler.driver().clone();
                            let st = store.clone();
                            let p = proxy.clone();
                            thread::spawn(move || {
                                let url = cfg_now.gemini_base_url.clone();
                                let toast = match d.ensure_tab(&cid, &url).and_then(|_| d.probe(&cid, &cfg_now.selectors, None)) {
                                    Ok(pr) => {
                                        let ok = pr.logged_in && !pr.login_wall;
                                        let note = pr.diagnostic_note.clone().unwrap_or_default();
                                        st.set_login_state(ok, note.clone(), Some(pr));
                                        format!("探测完成: logged_in={ok} ({note})")
                                    }
                                    Err(e) => format!("DOM 探测失败: {e}"),
                                };
                                let lit = serde_json::to_string(&toast).unwrap_or_default();
                                let _ = p.send_event(GuiEvent::EvalConsoleJs(format!(
                                    "window.__gwmToast && window.__gwmToast({lit});"
                                )));
                                let _ = p.send_event(GuiEvent::PushSnapshot);
                            });
                        }
                        "preview_humanize" => {
                            let prompt = msg.get("prompt").and_then(|x| x.as_str()).unwrap_or("");
                            let cfg_now = store.config();
                            let hmode = msg
                                .get("humanize_mode")
                                .and_then(|x| x.as_str())
                                .and_then(HumanizeMode::parse)
                                .unwrap_or(cfg_now.default_humanize_mode);
                            let preset = msg
                                .get("typing_preset")
                                .and_then(|x| x.as_str())
                                .and_then(TypingPreset::parse)
                                .unwrap_or(cfg_now.typing_profile.preset);
                            let dmode = msg
                                .get("drive_output")
                                .and_then(|x| x.as_str())
                                .and_then(DriveOutputMode::parse)
                                .unwrap_or(DriveOutputMode::Auto);
                            let seed = fastrand::u64(..);
                            let h = humanize_prompt(prompt, hmode, dmode, &cfg_now.drive, "preview", None, None, seed);
                            let plan = build_typing_plan(&h.output, &preset.profile(), seed.wrapping_add(11));
                            let payload = json!({
                                "humanized": h,
                                "typing_telemetry": plan.telemetry
                            });
                            let _ = console_wv.evaluate_script(&format!(
                                "window.__gwmPreview && window.__gwmPreview({payload});"
                            ));
                        }
                        "update_config" => {
                            if let Some(patch) = msg.get("patch") {
                                let toast = match store.update_config_patch(patch) {
                                    Ok(_) => "配置已保存".to_string(),
                                    Err(e) => format!("保存失败: {e}"),
                                };
                                let lit = serde_json::to_string(&toast).unwrap_or_default();
                                let _ = console_wv.evaluate_script(&format!(
                                    "window.__gwmConfigSaved && window.__gwmConfigSaved({lit});"
                                ));
                            }
                            push_snapshot(&console_wv, &store, bridge_port);
                        }
                        "drive_list" => {
                            let cfg_now = store.config();
                            let folder = msg.get("folder_id").and_then(|x| x.as_str()).map(String::from);
                            let query = msg.get("query").and_then(|x| x.as_str()).map(String::from);
                            let p = proxy.clone();
                            thread::spawn(move || {
                                let collector = DriveCollector::new(cfg_now.drive);
                                let res = if let Some(q) = query.filter(|s| !s.trim().is_empty()) {
                                    collector.search_by_name(&q, folder.as_deref())
                                } else {
                                    collector.list_folder(folder.as_deref(), 25)
                                };
                                match res {
                                    Ok(items) => {
                                        if let Ok(j) = serde_json::to_string(&items) {
                                            let _ = p.send_event(GuiEvent::EvalConsoleJs(format!(
                                                "window.__gwmDriveList && window.__gwmDriveList({j});"
                                            )));
                                        }
                                    }
                                    Err(e) => {
                                        let err_lit = serde_json::to_string(&format!("gdrive 查询失败: {e}")).unwrap_or_default();
                                        let _ = p.send_event(GuiEvent::EvalConsoleJs(format!(
                                            "window.__gwmToast && window.__gwmToast({err_lit});"
                                        )));
                                    }
                                }
                            });
                        }
                        "drive_collect" => {
                            let cfg_now = store.config();
                            let fid = msg.get("file_id").and_then(|x| x.as_str()).map(String::from);
                            let tag = msg.get("artifact_tag").and_then(|x| x.as_str()).map(String::from);
                            let folder = msg.get("folder_id").and_then(|x| x.as_str()).map(String::from);
                            let fmt = msg.get("export_format").and_then(|x| x.as_str()).map(String::from);
                            let d = scheduler.driver().clone();
                            let p = proxy.clone();
                            let st = store.clone();
                            thread::spawn(move || {
                                let out_dir = ensure_artifact_subdir(&cfg_now.data_dir);
                                // Prefer embedded WebView2 session fetch when an explicit Drive/Docs URL or ID is given.
                                let wv_res = fid
                                    .as_deref()
                                    .filter(|s| !s.trim().is_empty())
                                    .map(|ref_s| {
                                        d.fetch_drive_via_webview(ref_s, fmt.as_deref())
                                            .and_then(|dl| save_webview_download(&dl, &out_dir))
                                    });
                                let final_res = match wv_res {
                                    Some(Ok(dref)) => {
                                        st.log(
                                            "info",
                                            "drive",
                                            None,
                                            format!("Collected Drive file via WebView2 session: '{}' ({} bytes)", dref.name, dref.size_bytes),
                                        );
                                        Ok(dref)
                                    }
                                    Some(Err(wv_err)) => {
                                        st.log(
                                            "warn",
                                            "drive",
                                            None,
                                            format!("WebView2 Drive fetch failed ({wv_err}); falling back to gdrive CLI"),
                                        );
                                        let collector = DriveCollector::new(cfg_now.drive);
                                        collector.resolve_and_collect(
                                            fid.as_deref(),
                                            tag.as_deref(),
                                            folder.as_deref(),
                                            &out_dir,
                                            fmt.as_deref(),
                                        )
                                    }
                                    None => {
                                        let collector = DriveCollector::new(cfg_now.drive);
                                        collector.resolve_and_collect(
                                            None,
                                            tag.as_deref(),
                                            folder.as_deref(),
                                            &out_dir,
                                            fmt.as_deref(),
                                        )
                                    }
                                };
                                match final_res {
                                    Ok(dref) => {
                                        let preview = DriveCollector::read_text_preview(&dref.local_path, 4000);
                                        let payload = json!({ "artifact": dref, "preview": preview });
                                        let _ = p.send_event(GuiEvent::EvalConsoleJs(format!(
                                            "window.__gwmDriveCollected && window.__gwmDriveCollected({payload});"
                                        )));
                                    }
                                    Err(e) => {
                                        let err_lit = serde_json::to_string(&format!("云盘收取失败: {e}")).unwrap_or_default();
                                        let _ = p.send_event(GuiEvent::EvalConsoleJs(format!(
                                            "window.__gwmToast && window.__gwmToast({err_lit});"
                                        )));
                                    }
                                }
                                let _ = p.send_event(GuiEvent::PushSnapshot);
                            });
                        }
                        _ => {}
                    }
                }
            },
            _ => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{is_allowed_embedded_url, is_http_or_https_url};

    #[test]
    fn embedded_url_policy_allows_http_https_about_and_blocks_dangerous_schemes() {
        assert!(is_allowed_embedded_url("https://gemini.google.com/app"));
        assert!(is_allowed_embedded_url("http://127.0.0.1:8080/test"));
        assert!(is_allowed_embedded_url("about:blank"));
        assert!(is_http_or_https_url("HTTPS://example.com/path"));
        assert!(!is_http_or_https_url("about:blank"));
        assert!(!is_http_or_https_url("https://"));
        assert!(!is_allowed_embedded_url("javascript:alert(1)"));
        assert!(!is_allowed_embedded_url("file:///C:/Windows/win.ini"));
        assert!(!is_allowed_embedded_url("data:text/html,<h1>hi</h1>"));
        assert!(!is_allowed_embedded_url("ms-edge://settings"));
    }
}

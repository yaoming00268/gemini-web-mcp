use crate::bridge_http::{
    generate_token, make_daemon_info, read_daemon_info, remove_daemon_info, write_daemon_info,
    BridgeClient, BridgeHttpServer,
};
use crate::bridge_js;
use crate::config::{AppConfig, HumanizeMode, SelectorOverrides, TypingPreset};
use crate::console_ui::CONSOLE_HTML;
use crate::drive::{
    build_drive_file_download_plan, build_webview_export_plan, decode_base64, encode_base64,
    ensure_artifact_subdir, is_bare_drive_id, is_google_error_page, save_webview_download,
    DriveCollector, WebViewDriveDownload, WebViewDrivePlan, MAX_ATTACHMENT_BYTES,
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
use std::path::PathBuf;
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

fn devtools_enabled() -> bool {
    cfg!(debug_assertions)
        || std::env::var("GWM_DEVTOOLS")
            .ok()
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

#[cfg(target_os = "windows")]
fn post_webview_json_message(wv: &WebView, json_payload: &str) -> Result<()> {
    use windows::core::HSTRING;
    let controller = wv.controller();
    let core = unsafe { controller.CoreWebView2() }
        .map_err(|e| anyhow::anyhow!("CoreWebView2 unavailable: {e}"))?;
    let wide = HSTRING::from(json_payload);
    unsafe { core.PostWebMessageAsJson(&wide) }
        .map_err(|e| anyhow::anyhow!("PostWebMessageAsJson failed: {e}"))?;
    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn post_webview_json_message(_wv: &WebView, _json_payload: &str) -> Result<()> {
    anyhow::bail!("PostWebMessageAsJson is only supported on Windows WebView2")
}

#[cfg(target_os = "windows")]
type CaptureDoneCallback = Box<dyn FnOnce() + Send + 'static>;

#[cfg(target_os = "windows")]
fn capture_webview_png(
    wv: &WebView,
    mut on_done: Option<CaptureDoneCallback>,
    reply: Sender<Result<Vec<u8>>>,
) {
    use std::io::SeekFrom;
    use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG;
    use webview2_com::CapturePreviewCompletedHandler;
    use windows::Win32::System::Com::{IStream, STREAM_SEEK_SET};
    use windows::Win32::UI::Shell::SHCreateMemStream;

    let controller = wv.controller();
    let core = match unsafe { controller.CoreWebView2() } {
        Ok(c) => c,
        Err(e) => {
            if let Some(cb) = on_done.take() {
                cb();
            }
            let _ = reply.send(Err(anyhow::anyhow!("CoreWebView2 unavailable: {e}")));
            return;
        }
    };
    let stream_opt: Option<IStream> = unsafe { SHCreateMemStream(None) };
    let Some(stream) = stream_opt else {
        if let Some(cb) = on_done.take() {
            cb();
        }
        let _ = reply.send(Err(anyhow::anyhow!("SHCreateMemStream returned null")));
        return;
    };
    let stream_for_cb = stream.clone();
    let on_done_shared: Arc<parking_lot::Mutex<Option<CaptureDoneCallback>>> =
        Arc::new(parking_lot::Mutex::new(on_done));
    let on_done_cb = on_done_shared.clone();
    let reply_cb = reply.clone();
    let handler = CapturePreviewCompletedHandler::create(Box::new(move |hr| {
        if let Some(cb) = on_done_cb.lock().take() {
            cb();
        }
        if let Err(e) = hr {
            let _ = reply_cb.send(Err(anyhow::anyhow!("CapturePreview failed: {e}")));
            return Ok(());
        }
        let res: Result<Vec<u8>> = (|| {
            let mut pos = 0u64;
            unsafe {
                stream_for_cb.Seek(0, STREAM_SEEK_SET, Some(&mut pos))?;
            }
            let mut buf = Vec::new();
            let mut chunk = [0u8; 8192];
            loop {
                let mut read = 0u32;
                let hr_read = unsafe {
                    stream_for_cb.Read(
                        chunk.as_mut_ptr() as *mut std::ffi::c_void,
                        chunk.len() as u32,
                        Some(&mut read),
                    )
                };
                if read > 0 {
                    buf.extend_from_slice(&chunk[..read as usize]);
                }
                if hr_read.is_err() || read == 0 {
                    break;
                }
            }
            let _ = SeekFrom::Start(0);
            if buf.is_empty() {
                anyhow::bail!("CapturePreview returned empty PNG stream");
            }
            Ok(buf)
        })();
        let _ = reply_cb.send(res);
        Ok(())
    }));
    if let Err(e) = unsafe {
        core.CapturePreview(
            COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
            &stream,
            &handler,
        )
    } {
        if let Some(cb) = on_done_shared.lock().take() {
            cb();
        }
        let _ = reply.send(Err(anyhow::anyhow!("CapturePreview invocation failed: {e}")));
    }
}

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

/// Control rendering visibility of embedded WebView2 worker tabs to cut GPU/CPU overhead.
/// Background tabs keep JS timers and network active (`BackgroundThrottlingPolicy::Disabled`)
/// while `put_IsVisible(false)` suspends visual presentation/compositing unless the user is
/// actually viewing that tab in a visible console window (or `render_inactive_tabs` is true).
#[allow(clippy::too_many_arguments)]
fn sync_tabs_layer(
    console_wv: &WebView,
    tabs: &HashMap<String, WebView>,
    capturing_tabs: &HashMap<String, usize>,
    active_tab_id: Option<&str>,
    window_visible: bool,
    viewport_visible: bool,
    render_inactive_tabs: bool,
    viewport_rect: Rect,
    store: &AppStore,
) {
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
    let mut visible_count = 0usize;
    for (id, wv) in tabs {
        let _ = wv.set_bounds(viewport_rect);
        let is_active = window_visible && viewport_visible && active_tab_id == Some(id.as_str());
        let is_capturing = capturing_tabs.get(id).copied().unwrap_or(0) > 0;
        let should_render = is_active || render_inactive_tabs || is_capturing;
        let _ = wv.set_visible(should_render);
        if should_render {
            visible_count += 1;
        }
        if !is_active {
            let hwnd = wv.hwnd().0;
            unsafe {
                let _ = SetWindowPos(hwnd, HWND_BOTTOM, 0, 0, 0, 0, flags);
            }
        }
    }
    store.set_tab_render_stats(tabs.len(), visible_count);
    let _ = console_wv.set_visible(window_visible);
    if window_visible {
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
    visible: bool,
    proxy: EventLoopProxy<GuiEvent>,
    store: AppStore,
    drive_dl_slot: Option<Arc<parking_lot::Mutex<Option<PendingDriveDownload>>>>,
) -> std::result::Result<WebView, wry::Error> {
    let tab_id = conv_id.to_string();
    let mut builder = WebViewBuilder::new_with_web_context(web_context)
        .with_bounds(bounds)
        .with_visible(visible)
        .with_background_throttling(BackgroundThrottlingPolicy::Disabled)
        .with_additional_browser_args(
            "--disable-backgrounding-occluded-windows --disable-renderer-backgrounding --disable-background-timer-throttling",
        )
        .with_url(url)
        .with_devtools(devtools_enabled())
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
        });
    if let Some(slot) = drive_dl_slot {
        let slot_done = slot.clone();
        builder = builder
            .with_download_started_handler(move |dl_url, dest_path| {
                    let _ = dl_url;
                    let mut g = slot.lock();
                if let Some(pending) = g.as_mut() {
                    let orig_name = dest_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("drive_download.bin")
                        .to_string();
                    let target = pending.dest_dir.join(format!(
                        ".gwm_dl_{}_{}",
                        uuid::Uuid::new_v4().simple(),
                        orig_name.replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_")
                    ));
                    pending.original_name = Some(orig_name);
                    *dest_path = target.clone();
                    pending.saved_path = Some(target);
                    true
                } else {
                    false
                }
            })
            .with_download_completed_handler(move |dl_url, completed_path, success| {
                let mut g = slot_done.lock();
                if let Some(pending) = g.take() {
                    let final_path = completed_path.or(pending.saved_path);
                    let res = if success {
                        match final_path {
                            Some(p) => Ok((
                                p,
                                pending
                                    .original_name
                                    .unwrap_or_else(|| "drive_download.bin".to_string()),
                                dl_url,
                            )),
                            None => Err(anyhow::anyhow!("WebView2 download finished without path")),
                        }
                    } else {
                        Err(anyhow::anyhow!("WebView2 native download failed for {dl_url}"))
                    };
                    let _ = pending.reply.send(res);
                }
            });
    }
    builder.build_as_child(window)
}

struct PendingDriveDownload {
    dest_dir: PathBuf,
    original_name: Option<String>,
    saved_path: Option<PathBuf>,
    reply: Sender<Result<(PathBuf, String, String)>>,
}

struct TabCloseGuard<'a> {
    driver: &'a WryDriverHandle,
    tab_id: &'a str,
    armed: bool,
}

impl<'a> TabCloseGuard<'a> {
    fn new(driver: &'a WryDriverHandle, tab_id: &'a str) -> Self {
        Self {
            driver,
            tab_id,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TabCloseGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            // Reclaim heavy Docs/Drive/Customize renderer process memory once the operation finishes.
            let _ = self.driver.close_tab(self.tab_id);
        }
    }
}

/// Temporarily un-suspend WebView2 compositing/timers for a hidden tab inside the
/// still-hidden parent window so Chromium does not throttle image decoding, Angular
/// overlay portals, or click/submit transitions.
struct UiOpGuard<'a> {
    proxy: &'a EventLoopProxy<GuiEvent>,
    conv_id: String,
}

impl<'a> UiOpGuard<'a> {
    fn acquire(proxy: &'a EventLoopProxy<GuiEvent>, conv_id: &str) -> Self {
        let _ = proxy.send_event(GuiEvent::BeginUiOp {
            conv_id: conv_id.to_string(),
        });
        thread::sleep(Duration::from_millis(150));
        Self {
            proxy,
            conv_id: conv_id.to_string(),
        }
    }
}

impl Drop for UiOpGuard<'_> {
    fn drop(&mut self) {
        let _ = self.proxy.send_event(GuiEvent::EndUiOp {
            conv_id: self.conv_id.clone(),
        });
    }
}

fn validate_gemini_url(url_s: &str) -> Result<String> {
    let trimmed = url_s.trim();
    let parsed = url::Url::parse(trimmed).map_err(|e| anyhow::anyhow!("invalid URL '{trimmed}': {e}"))?;
    if parsed.scheme() != "https" {
        anyhow::bail!("URL must use https:// (got '{}')", parsed.scheme());
    }
    if parsed.host_str() != Some("gemini.google.com") {
        anyhow::bail!("URL must stay on host gemini.google.com");
    }
    Ok(parsed.to_string())
}

fn validate_https_url(url_s: &str) -> Result<String> {
    let trimmed = url_s.trim();
    let parsed = url::Url::parse(trimmed).map_err(|e| anyhow::anyhow!("invalid server_url '{trimmed}': {e}"))?;
    if parsed.scheme() != "https" || parsed.host_str().is_none() {
        anyhow::bail!("server_url must be a valid https:// URL");
    }
    Ok(parsed.to_string())
}

enum GuiEvent {
    EnsureTab {
        conv_id: String,
        url: String,
        reply: Sender<Result<bool>>,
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
    PostWebMessageJson {
        conv_id: String,
        json_payload: String,
        reply: Sender<Result<()>>,
    },
    CaptureScreenshot {
        conv_id: String,
        reply: Sender<Result<Vec<u8>>>,
    },
    CaptureScreenshotReady {
        conv_id: String,
        reply: Sender<Result<Vec<u8>>>,
    },
    FinishScreenshotCapture {
        conv_id: String,
    },
    BeginUiOp {
        conv_id: String,
    },
    EndUiOp {
        conv_id: String,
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
    drive_dl_slot: Arc<parking_lot::Mutex<Option<PendingDriveDownload>>>,
    drive_op_lock: Arc<parking_lot::Mutex<()>>,
    customize_op_lock: Arc<parking_lot::Mutex<()>>,
    data_dir: PathBuf,
}

impl WryDriverHandle {
    fn try_delete_remote_once(&self, conv_id: &str, remote_id: &str, verify_polls: usize) -> Result<bool> {
        // Check if already disappeared before attempting UI clicks.
        if let Ok(chk) = self.eval_json(conv_id, bridge_js::js_verify_chat_deleted(remote_id)) {
            if chk.get("deleted").and_then(|x| x.as_bool()).unwrap_or(false) {
                return Ok(true);
            }
        }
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

        for _ in 0..verify_polls {
            thread::sleep(Duration::from_millis(500));
            let v4 = self.eval_json(conv_id, bridge_js::js_verify_chat_deleted(remote_id))?;
            if v4.get("deleted").and_then(|x| x.as_bool()).unwrap_or(false) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn fetch_drive_with_plan(&self, tab_id: &str, plan: &WebViewDrivePlan) -> Result<WebViewDriveDownload> {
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
                "JSON.stringify({ url: String(location.href || ''), rs: document.readyState, title: String(document.title || '') })"
                    .to_string(),
            ) {
                let u = v.get("url").and_then(|x| x.as_str()).unwrap_or("");
                let rs = v.get("rs").and_then(|x| x.as_str()).unwrap_or("");
                let title = v.get("title").and_then(|x| x.as_str()).unwrap_or("");
                if u.contains("accounts.google.com") || u.contains("/ServiceLogin") {
                    anyhow::bail!(
                        "Google sign-in required in embedded browser to collect Drive artifact"
                    );
                }
                let on_docs = u.contains("docs.google.com");
                let on_drive = u.contains("drive.google.com");
                if (on_docs || on_drive) && (rs == "interactive" || rs == "complete") {
                    if rs == "complete" && is_google_error_page(title, "", "text/html") {
                        anyhow::bail!("Google Drive/Docs returned error page: '{title}'");
                    }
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
                    let sample = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]);
                    if plan.ext != "html" && is_google_error_page(&title, &sample, &ct) {
                        fetch_err = Some(anyhow::anyhow!(
                            "Google Drive/Docs returned error or sign-in page instead of file content (title='{title}')"
                        ));
                        break;
                    }
                    return Ok(WebViewDriveDownload {
                        file_id: plan.file_id.clone(),
                        title,
                        mime_type: if ct.is_empty() {
                            plan.mime_type.clone()
                        } else {
                            ct
                        },
                        web_url: final_url,
                        export_format: plan.export_format.clone(),
                        ext: plan.ext.clone(),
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

        // Fallback 1: for Google Docs/Sheets/Slides, read rendered text from /mobilebasic or /htmlview.
        if plan.fallback_page_url.is_some() {
            if let Ok(fb) = self.eval_json(tab_id, bridge_js::js_read_gdoc_fallback()) {
                if fb.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) {
                    let text = fb.get("text").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    let title = fb.get("title").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    if is_google_error_page(&title, &text, "text/html") {
                        return Err(anyhow::anyhow!(
                            "Google Docs fallback page reported error/not-found (title='{title}')"
                        ));
                    }
                    if !text.trim().is_empty() {
                        let fb_url = fb
                            .get("url")
                            .and_then(|x| x.as_str())
                            .unwrap_or(&plan.origin_page_url)
                            .to_string();
                        let want_md = plan.ext == "md";
                        let cleaned = crate::drive::sanitize_google_docs_text(&text, want_md);
                        let (out_ext, out_mime) = if want_md {
                            ("md", "text/markdown; charset=utf-8")
                        } else {
                            ("txt", "text/plain; charset=utf-8")
                        };
                        return Ok(WebViewDriveDownload {
                            file_id: plan.file_id.clone(),
                            title,
                            mime_type: out_mime.to_string(),
                            web_url: fb_url,
                            export_format: Some(out_ext.to_string()),
                            ext: out_ext.to_string(),
                            bytes: cleaned.into_bytes(),
                        });
                    }
                }
            }
        }

        // Fallback 2: for non-Docs Drive files, trigger native WebView2 download (zero CORS issue).
        if plan.fallback_page_url.is_none() {
            return self.download_drive_via_native_webview(tab_id, plan);
        }

        Err(fetch_err.unwrap_or_else(|| anyhow::anyhow!("timed out waiting for WebView2 Drive export")))
    }

    fn download_drive_via_native_webview(
        &self,
        tab_id: &str,
        plan: &WebViewDrivePlan,
    ) -> Result<WebViewDriveDownload> {
        let dest_dir = ensure_artifact_subdir(&self.data_dir);
        std::fs::create_dir_all(&dest_dir)?;
        let (tx, rx) = bounded(1);
        {
            let mut g = self.drive_dl_slot.lock();
            *g = Some(PendingDriveDownload {
                dest_dir,
                original_name: None,
                saved_path: None,
                reply: tx,
            });
        }
        self.proxy
            .send_event(GuiEvent::NavigateTab {
                conv_id: tab_id.to_string(),
                url: plan.export_url.clone(),
            })
            .map_err(|_| {
                let _ = self.drive_dl_slot.lock().take();
                anyhow::anyhow!("GUI event loop closed")
            })?;

        let recv = rx.recv_timeout(Duration::from_secs(45));
        let (saved_path, orig_name, final_url) = match recv {
            Ok(Ok(t)) => t,
            Ok(Err(e)) => {
                let _ = self.drive_dl_slot.lock().take();
                return Err(e);
            }
            Err(_) => {
                let _ = self.drive_dl_slot.lock().take();
                // Surface any rendered error page on the tab if download never started.
                if let Ok(v) = self.eval_json(
                    tab_id,
                    "JSON.stringify({ title: String(document.title || ''), text: String(document.body ? document.body.innerText || '' : '').slice(0, 1024) })".to_string(),
                ) {
                    let title = v.get("title").and_then(|x| x.as_str()).unwrap_or("");
                    let text = v.get("text").and_then(|x| x.as_str()).unwrap_or("");
                    if is_google_error_page(title, text, "text/html") {
                        anyhow::bail!("Google Drive download rejected or not found (title='{title}')");
                    }
                }
                anyhow::bail!("timed out waiting for native WebView2 Drive download");
            }
        };

        let bytes = std::fs::read(&saved_path)
            .with_context(|| format!("read downloaded Drive file {:?}", saved_path))?;
        let _ = std::fs::remove_file(&saved_path);
        if bytes.is_empty() {
            anyhow::bail!("native WebView2 Drive download produced empty file");
        }
        let sample = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]);
        let ext = std::path::Path::new(&orig_name)
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| plan.ext.clone());
        let mime = crate::drive::infer_mime_type(&orig_name).to_string();
        if ext != "html" && ext != "htm" && is_google_error_page(&orig_name, &sample, &mime) {
            anyhow::bail!("Google Drive returned an error/sign-in page instead of '{orig_name}'");
        }
        let title_stem = std::path::Path::new(&orig_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&orig_name)
            .to_string();
        Ok(WebViewDriveDownload {
            file_id: plan.file_id.clone(),
            title: title_stem,
            mime_type: mime,
            web_url: final_url,
            export_format: None,
            ext,
            bytes,
        })
    }
    fn eval_json(&self, conv_id: &str, script: String) -> Result<Value> {
        self.eval_json_timeout(conv_id, script, Duration::from_secs(15))
    }

    fn post_web_message_json(&self, conv_id: &str, json_payload: String) -> Result<()> {
        let (tx, rx) = bounded(1);
        self.proxy
            .send_event(GuiEvent::PostWebMessageJson {
                conv_id: conv_id.to_string(),
                json_payload,
                reply: tx,
            })
            .map_err(|_| anyhow::anyhow!("GUI event loop closed"))?;
        rx.recv_timeout(Duration::from_secs(5))
            .context("timed out posting WebView2 web message")?
    }

    fn eval_json_timeout(&self, conv_id: &str, script: String, timeout: Duration) -> Result<Value> {
        let (tx, rx) = bounded(1);
        self.proxy
            .send_event(GuiEvent::EvalJs {
                conv_id: conv_id.to_string(),
                script,
                reply: tx,
            })
            .map_err(|_| anyhow::anyhow!("GUI event loop closed"))?;
        let raw = rx
            .recv_timeout(timeout)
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

    fn ensure_tab(&self, conv_id: &str, url: &str) -> Result<bool> {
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
        let _ui_guard = UiOpGuard::acquire(&self.proxy, conv_id);
        let attempts = match mode {
            TaskMode::Default => 1,
            TaskMode::Task => 10,
            _ => 4,
        };
        let mut last_note = String::from("mode check completed");
        for attempt in 0..attempts {
            let v = self.eval_json(conv_id, bridge_js::js_switch_mode(overrides, mode))?;
            if v.get("menu_opened").and_then(|x| x.as_bool()).unwrap_or(false) {
                thread::sleep(Duration::from_millis(380));
                let v2 = self.eval_json(conv_id, bridge_js::js_pick_open_menu_mode(mode))?;
                let applied = v2.get("applied").and_then(|x| x.as_bool()).unwrap_or(false);
                let note = v2
                    .get("note")
                    .and_then(|x| x.as_str())
                    .unwrap_or("menu picker completed")
                    .to_string();
                if applied {
                    return Ok(ModeSwitchReport { applied: true, note });
                }
                last_note = note;
                if attempt + 1 < attempts {
                    thread::sleep(Duration::from_millis(450));
                    continue;
                }
                return Ok(ModeSwitchReport { applied: false, note: last_note });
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

    fn switch_model(
        &self,
        conv_id: &str,
        overrides: &SelectorOverrides,
        model: &str,
    ) -> Result<ModeSwitchReport> {
        let _ui_guard = UiOpGuard::acquire(&self.proxy, conv_id);
        let mut last_note = String::from("model check completed");
        for attempt in 0..4 {
            let v = self.eval_json(conv_id, bridge_js::js_open_model_picker(overrides, model))?;
            if v.get("menu_opened").and_then(|x| x.as_bool()).unwrap_or(false) {
                let mut menu_saw_options = false;
                for pick_poll in 0..6 {
                    thread::sleep(Duration::from_millis(350));
                    let is_last_poll = pick_poll == 5;
                    let v2 = self.eval_json(
                        conv_id,
                        bridge_js::js_pick_model_option(model, is_last_poll),
                    )?;
                    let applied = v2.get("applied").and_then(|x| x.as_bool()).unwrap_or(false);
                    let avail_count = v2
                        .get("available_count")
                        .and_then(|x| x.as_u64())
                        .unwrap_or(0);
                    let note = v2
                        .get("note")
                        .and_then(|x| x.as_str())
                        .unwrap_or("model picker completed")
                        .to_string();
                    if applied {
                        thread::sleep(Duration::from_millis(400));
                        return Ok(ModeSwitchReport { applied: true, note });
                    }
                    last_note = note;
                    if avail_count > 0 {
                        menu_saw_options = true;
                        if !is_last_poll {
                            // Menu mounted options, none matched: close cleanly before next attempt.
                            let _ = self.eval_json(
                                conv_id,
                                bridge_js::js_pick_model_option(model, true),
                            );
                        }
                        break;
                    }
                }
                if attempt + 1 < 4 {
                    thread::sleep(Duration::from_millis(if menu_saw_options { 300 } else { 450 }));
                    continue;
                }
                return Ok(ModeSwitchReport { applied: false, note: last_note });
            }
            let applied = v.get("applied").and_then(|x| x.as_bool()).unwrap_or(false);
            let note = v
                .get("note")
                .and_then(|x| x.as_str())
                .unwrap_or("model check completed")
                .to_string();
            if applied {
                return Ok(ModeSwitchReport { applied, note });
            }
            last_note = note;
            if attempt + 1 < 4 {
                thread::sleep(Duration::from_millis(400));
            }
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
        let _ui_guard = UiOpGuard::acquire(&self.proxy, conv_id);
        // Wait up to 30s if an attachment upload is still in progress before clicking Send.
        for _ in 0..60 {
            match self.eval_json(conv_id, bridge_js::js_count_attachments(overrides, None)) {
                Ok(st) => {
                    let busy = st.get("busy").and_then(|x| x.as_bool()).unwrap_or(false);
                    if !busy {
                        break;
                    }
                }
                Err(_) => break,
            }
            thread::sleep(Duration::from_millis(500));
        }

        let initial_input = self
            .read_input_text(conv_id, overrides)
            .unwrap_or_default()
            .trim()
            .to_string();
        let initial_len = initial_input.chars().count();
        let baseline_poll = self.poll_response(conv_id, overrides).ok();
        let baseline_resp_count = baseline_poll.as_ref().map_or(0, |p| p.response_count);

        let mut dispatches = 0usize;
        let mut disabled_waits = 0usize;
        let mut last_err = String::from("submit failed");
        while dispatches < 3 && disabled_waits < 15 {
            let v = self.eval_json(conv_id, bridge_js::js_submit(overrides))?;
            let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
            let send_disabled = v
                .get("send_disabled")
                .and_then(|x| x.as_bool())
                .unwrap_or(false);
            if !ok {
                last_err = v
                    .get("error")
                    .and_then(|x| x.as_str())
                    .unwrap_or("submit failed")
                    .to_string();
                if send_disabled {
                    disabled_waits += 1;
                    thread::sleep(Duration::from_millis(1000));
                    continue;
                }
                anyhow::bail!("{last_err}");
            }
            dispatches += 1;
            thread::sleep(Duration::from_millis(900));

            // Verify at least one post-submit transition occurred so we never wait 480s on a dead click.
            let poll = self.poll_response(conv_id, overrides).ok();
            let cur_input = self
                .read_input_text(conv_id, overrides)
                .unwrap_or_default()
                .trim()
                .to_string();
            let cur_len = cur_input.chars().count();
            let input_cleared = initial_len > 0 && (cur_len == 0 || cur_len * 2 < initial_len);
            let generating = poll.as_ref().is_some_and(|p| p.generating);
            let got_remote = poll.as_ref().is_some_and(|p| p.remote_id.is_some());
            let resp_grew = poll
                .as_ref()
                .is_some_and(|p| p.response_count > baseline_resp_count);
            if input_cleared || generating || got_remote || resp_grew {
                return Ok(());
            }
            last_err = format!(
                "submit did not trigger generation or clear composer (attempt {dispatches}/3, composer_len={cur_len})"
            );
            if dispatches == 2 {
                // On final retry try Enter key directly on the composer in case the button click was intercepted.
                let _ = self.eval_json(
                    conv_id,
                    r#"(() => {
  const el = document.querySelector('div.ql-editor[contenteditable="true"], rich-textarea [contenteditable="true"], textarea');
  if (el) {
    el.focus();
    el.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', bubbles: true, cancelable: true }));
    el.dispatchEvent(new KeyboardEvent('keyup', { key: 'Enter', code: 'Enter', bubbles: true }));
  }
  return JSON.stringify({ ok: true });
})()"#.to_string(),
                );
                thread::sleep(Duration::from_millis(900));
                let poll2 = self.poll_response(conv_id, overrides).ok();
                let cur_len2 = self
                    .read_input_text(conv_id, overrides)
                    .unwrap_or_default()
                    .trim()
                    .chars()
                    .count();
                if cur_len2 == 0
                    || cur_len2 * 2 < initial_len
                    || poll2.as_ref().is_some_and(|p| p.generating || p.remote_id.is_some() || p.response_count > baseline_resp_count)
                {
                    return Ok(());
                }
            }
        }
        anyhow::bail!("{last_err}")
    }

    fn poll_response(&self, conv_id: &str, overrides: &SelectorOverrides) -> Result<PollResponse> {
        let v = self.eval_json(conv_id, bridge_js::js_poll_response(overrides))?;
        serde_json::from_value(v).context("parse PollResponse")
    }

    fn delete_remote_chat(&self, conv_id: &str, remote_id: &str) -> Result<()> {
        // First attempt with generous sidebar settle wait (7s), then one full retry
        // to handle transient Angular sidebar re-render races.
        match self.try_delete_remote_once(conv_id, remote_id, 14) {
            Ok(true) => return Ok(()),
            Ok(false) => {
                thread::sleep(Duration::from_millis(800));
                if self.try_delete_remote_once(conv_id, remote_id, 10)? {
                    return Ok(());
                }
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(800));
                if self.try_delete_remote_once(conv_id, remote_id, 12)? {
                    return Ok(());
                }
            }
        }
        anyhow::bail!("remote chat {remote_id} still visible in sidebar after delete confirm");
    }

    fn fetch_drive_via_webview(
        &self,
        url_or_id: &str,
        export_format: Option<&str>,
    ) -> Result<WebViewDriveDownload> {
        let _op_guard = self.drive_op_lock.lock();
        let tab_id = "__drive__";
        // Reclaim heavy Docs/Drive renderer process memory on exit.
        let _close_guard = TabCloseGuard::new(self, tab_id);
        let plan = build_webview_export_plan(url_or_id, export_format)?;
        match self.fetch_drive_with_plan(tab_id, &plan) {
            Ok(dl) => Ok(dl),
            Err(docs_err) if is_bare_drive_id(url_or_id) && plan.fallback_page_url.is_some() => {
                // Bare IDs might be regular Drive files (.rs/.pdf/.zip) rather than Google Docs.
                let file_plan = build_drive_file_download_plan(&plan.file_id);
                self.fetch_drive_with_plan(tab_id, &file_plan).map_err(|file_err| {
                    anyhow::anyhow!(
                        "Drive collect failed as Google Doc ({docs_err}) and as Drive file ({file_err})"
                    )
                })
            }
            Err(e) => Err(e),
        }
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
        let _ui_guard = UiOpGuard::acquire(&self.proxy, conv_id);
        let b64 = encode_base64(bytes);
        let before_val =
            self.eval_json(conv_id, bridge_js::js_count_attachments(overrides, Some(filename)))?;
        let before = before_val
            .get("count")
            .and_then(|x| x.as_u64())
            .unwrap_or(0);

        let accept_polls = if bytes.len() > 400_000 { 20 } else { 15 };
        let mut tier_notes: Vec<String> = Vec::new();
        for tier in ["paste", "drop", "file_input"] {
            let res = self.eval_json_timeout(
                conv_id,
                bridge_js::js_attach_file(overrides, filename, mime_type, &b64, tier),
                Duration::from_secs(45),
            )?;
            if !res.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) {
                let err = res
                    .get("error")
                    .and_then(|x| x.as_str())
                    .unwrap_or("attach script failed")
                    .to_string();
                tier_notes.push(format!("{tier} ({err})"));
                continue;
            }
            let method = res
                .get("method")
                .and_then(|x| x.as_str())
                .unwrap_or(tier)
                .to_string();

            // Wait up to 6s (8s for >400 KB) to verify Gemini Web accepted the file.
            let mut accepted = false;
            let mut upload_err_seen: Option<String> = None;
            for _ in 0..accept_polls {
                thread::sleep(Duration::from_millis(400));
                if let Ok(st) = self.eval_json(
                    conv_id,
                    bridge_js::js_count_attachments(overrides, Some(filename)),
                ) {
                    let count = st.get("count").and_then(|x| x.as_u64()).unwrap_or(0);
                    let busy = st.get("busy").and_then(|x| x.as_bool()).unwrap_or(false);
                    let matched_name = st
                        .get("matched_filename")
                        .and_then(|x| x.as_bool())
                        .unwrap_or(false);
                    let err_msg = st
                        .get("upload_error")
                        .and_then(|x| x.as_str())
                        .map(String::from);
                    if count > before || busy || matched_name {
                        accepted = true;
                        break;
                    }
                    if let Some(em) = err_msg {
                        upload_err_seen = Some(em);
                        break;
                    }
                }
            }
            if !accepted {
                let reason = upload_err_seen
                    .map(|e| format!("upload error: {e}"))
                    .unwrap_or_else(|| "no attachment preview appeared".to_string());
                tier_notes.push(format!("{method} ({reason})"));
                continue;
            }

            // Wait up to 45s for upload progress bar to finish before typing/submitting.
            let mut post_err: Option<String> = None;
            for _ in 0..90 {
                if let Ok(st) = self.eval_json(
                    conv_id,
                    bridge_js::js_count_attachments(overrides, Some(filename)),
                ) {
                    let busy = st.get("busy").and_then(|x| x.as_bool()).unwrap_or(false);
                    if let Some(em) = st.get("upload_error").and_then(|x| x.as_str()) {
                        post_err = Some(em.to_string());
                        break;
                    }
                    if !busy {
                        break;
                    }
                }
                thread::sleep(Duration::from_millis(500));
            }
            if let Some(em) = post_err {
                tier_notes.push(format!("{method} (upload error after progress: {em})"));
                continue;
            }
            // Re-verify the preview chip still exists once uploading settles.
            if let Ok(st) = self.eval_json(
                conv_id,
                bridge_js::js_count_attachments(overrides, Some(filename)),
            ) {
                let count = st.get("count").and_then(|x| x.as_u64()).unwrap_or(0);
                let matched_name = st
                    .get("matched_filename")
                    .and_then(|x| x.as_bool())
                    .unwrap_or(false);
                if count <= before && !matched_name {
                    tier_notes.push(format!("{method} (upload disappeared after progress)"));
                    continue;
                }
            }
            return Ok(method);
        }
        anyhow::bail!("failed to attach '{filename}': {}", tier_notes.join("; "))
    }

    fn invoke_skill(
        &self,
        conv_id: &str,
        overrides: &SelectorOverrides,
        skill_name: &str,
    ) -> Result<crate::models::SkillInvokeResult> {
        let clean = skill_name.trim().trim_start_matches('@').trim();
        if clean.is_empty() {
            anyhow::bail!("skill name cannot be empty");
        }
        let typed = self.eval_json(conv_id, bridge_js::js_type_skill_mention(overrides, clean))?;
        if !typed.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) {
            let err = typed
                .get("error")
                .and_then(|x| x.as_str())
                .unwrap_or("failed to type @skill mention");
            return Ok(crate::models::SkillInvokeResult {
                skill: clean.to_string(),
                applied: false,
                method: "inline_text".to_string(),
                matched_label: None,
                note: Some(err.to_string()),
            });
        }
        let mut last_avail = Vec::new();
        for attempt in 0..4 {
            thread::sleep(Duration::from_millis(if attempt == 0 { 550 } else { 350 }));
            let picked = self.eval_json(conv_id, bridge_js::js_pick_skill_mention(overrides, clean))?;
            if picked.get("matched").and_then(|x| x.as_bool()).unwrap_or(false) {
                let matched_label = picked
                    .get("matched_label")
                    .and_then(|x| x.as_str())
                    .map(String::from);
                thread::sleep(Duration::from_millis(250));
                return Ok(crate::models::SkillInvokeResult {
                    skill: clean.to_string(),
                    applied: true,
                    method: "mention_chip".to_string(),
                    matched_label,
                    note: Some("selected @skill mention from autocomplete menu".to_string()),
                });
            }
            if let Some(arr) = picked.get("available").and_then(|x| x.as_array()) {
                last_avail = arr
                    .iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect();
            }
        }
        // Keep @skill inline with a trailing space when popup didn't match so the prompt still reads naturally.
        let _ = self.eval_json(conv_id, bridge_js::js_append_composer_separator(overrides));
        let note = if last_avail.is_empty() {
            "no @mention popup detected; kept @skill inline as text".to_string()
        } else {
            format!(
                "no exact match in @mention popup; kept inline (available={})",
                last_avail.join(", ")
            )
        };
        Ok(crate::models::SkillInvokeResult {
            skill: clean.to_string(),
            applied: false,
            method: "inline_text".to_string(),
            matched_label: None,
            note: Some(note),
        })
    }

    fn append_composer_separator(&self, conv_id: &str, overrides: &SelectorOverrides) -> Result<()> {
        let _ = self.eval_json(conv_id, bridge_js::js_append_composer_separator(overrides))?;
        Ok(())
    }

    fn list_skills(
        &self,
        query: Option<&str>,
        installed_only: bool,
    ) -> Result<Vec<crate::models::GeminiWebSkill>> {
        let _op_guard = self.customize_op_lock.lock();
        let tab_id = "__customize__";
        let _close_guard = TabCloseGuard::new(self, tab_id);
        let url = "https://gemini.google.com/customize/skills";
        self.ensure_tab(tab_id, url)?;
        let _ = self.proxy.send_event(GuiEvent::NavigateTab {
            conv_id: tab_id.to_string(),
            url: url.to_string(),
        });
        thread::sleep(Duration::from_millis(2200));

        let mut last_val = serde_json::json!({});
        for _ in 0..8 {
            let v = self.eval_json(tab_id, bridge_js::js_list_skills(query, installed_only))?;
            if v.get("login_wall").and_then(|x| x.as_bool()).unwrap_or(false) {
                anyhow::bail!("Google sign-in required on /customize/skills");
            }
            if v.get("challenge_wall").and_then(|x| x.as_bool()).unwrap_or(false) {
                anyhow::bail!("verification challenge detected on /customize/skills");
            }
            let count = v
                .get("skills")
                .and_then(|x| x.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            let create_found = v
                .get("create_button_found")
                .and_then(|x| x.as_bool())
                .unwrap_or(false);
            last_val = v;
            if count > 0 || create_found {
                break;
            }
            thread::sleep(Duration::from_millis(750));
        }
        let skills: Vec<crate::models::GeminiWebSkill> = serde_json::from_value(
            last_val
                .get("skills")
                .cloned()
                .unwrap_or_else(|| serde_json::json!([])),
        )
        .unwrap_or_default();
        Ok(skills)
    }

    fn create_skill(
        &self,
        req: &crate::models::CreateSkillRequest,
    ) -> Result<crate::models::CreateSkillResult> {
        let name = req.name.trim();
        if name.is_empty() {
            anyhow::bail!("skill name cannot be empty");
        }
        let editor_url = match req.editor_url.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(u) => validate_gemini_url(u)?,
            None => "https://gemini.google.com/customize/skills?skillEditor".to_string(),
        };
        let upload_mode = req.upload_path.is_some();

        let _op_guard = self.customize_op_lock.lock();
        let tab_id = "__customize__";
        let mut close_guard = TabCloseGuard::new(self, tab_id);
        self.ensure_tab(tab_id, &editor_url)?;
        let _ = self.proxy.send_event(GuiEvent::NavigateTab {
            conv_id: tab_id.to_string(),
            url: editor_url.clone(),
        });
        thread::sleep(Duration::from_millis(2400));

        // Detect whether editor form opened directly from ?skillEditor; if not, fall back to /customize/skills -> 创建 -> 手动创建/上传.
        let mut opened = false;
        for _ in 0..4 {
            let st = self.eval_json(tab_id, bridge_js::js_open_manual_skill_editor(upload_mode))?;
            if st.get("login_wall").and_then(|x| x.as_bool()).unwrap_or(false) {
                anyhow::bail!("Google sign-in required to create skill");
            }
            if st.get("challenge_wall").and_then(|x| x.as_bool()).unwrap_or(false) {
                anyhow::bail!("verification challenge required on skill editor");
            }
            if st.get("already_open").and_then(|x| x.as_bool()).unwrap_or(false) {
                opened = true;
                break;
            }
            if st.get("menu_opened").and_then(|x| x.as_bool()).unwrap_or(false) {
                thread::sleep(Duration::from_millis(450));
                let pick = self.eval_json(tab_id, bridge_js::js_click_skill_create_menu_item(upload_mode))?;
                if pick.get("clicked").and_then(|x| x.as_bool()).unwrap_or(false) {
                    thread::sleep(Duration::from_millis(1200));
                    opened = true;
                    break;
                }
            }
            thread::sleep(Duration::from_millis(750));
        }

        if !opened {
            let list_url = "https://gemini.google.com/customize/skills";
            let _ = self.proxy.send_event(GuiEvent::NavigateTab {
                conv_id: tab_id.to_string(),
                url: list_url.to_string(),
            });
            thread::sleep(Duration::from_millis(2200));
            let st = self.eval_json(tab_id, bridge_js::js_open_manual_skill_editor(upload_mode))?;
            if st.get("menu_opened").and_then(|x| x.as_bool()).unwrap_or(false) {
                thread::sleep(Duration::from_millis(450));
                let _ = self.eval_json(tab_id, bridge_js::js_click_skill_create_menu_item(upload_mode))?;
                thread::sleep(Duration::from_millis(1400));
            }
        }

        let mut fields_found = Vec::new();
        let mut available_buttons = Vec::new();
        let applied;

        if let Some(ref upath) = req.upload_path {
            let bytes = std::fs::read(upath)?;
            let b64 = encode_base64(&bytes);
            let fname = upath
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("SKILL.md");
            let mime = crate::drive::infer_mime_type(fname);
            let res = self.eval_json_timeout(
                tab_id,
                bridge_js::js_upload_skill_file(fname, mime, &b64),
                Duration::from_secs(45),
            )?;
            applied = res.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
            if applied {
                fields_found.push("file_input".to_string());
                thread::sleep(Duration::from_millis(1000));
            }
        } else {
            let fill = self.eval_json(
                tab_id,
                bridge_js::js_fill_skill_editor(
                    name,
                    req.description.as_deref(),
                    req.instructions.as_deref(),
                ),
            )?;
            applied = fill.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
            if let Some(arr) = fill.get("fields_found").and_then(|x| x.as_array()) {
                fields_found = arr.iter().filter_map(|v| v.as_str().map(String::from)).collect();
            }
            if let Some(arr) = fill.get("available_buttons").and_then(|x| x.as_array()) {
                available_buttons = arr.iter().filter_map(|v| v.as_str().map(String::from)).collect();
            }
        }

        let mut saved = false;
        let mut verified = false;
        let note;
        if req.save && applied {
            thread::sleep(Duration::from_millis(300));
            let sv = self.eval_json(tab_id, bridge_js::js_click_skill_save())?;
            saved = sv.get("clicked").and_then(|x| x.as_bool()).unwrap_or(false);
            if let Some(arr) = sv.get("available_buttons").and_then(|x| x.as_array()) {
                available_buttons = arr.iter().filter_map(|v| v.as_str().map(String::from)).collect();
            }
            if saved {
                thread::sleep(Duration::from_millis(2400));
                let _ = self.proxy.send_event(GuiEvent::NavigateTab {
                    conv_id: tab_id.to_string(),
                    url: "https://gemini.google.com/customize/skills".to_string(),
                });
                thread::sleep(Duration::from_millis(1800));
                if let Ok(chk) = self.eval_json(tab_id, bridge_js::js_list_skills(Some(name), false)) {
                    verified = chk
                        .get("skills")
                        .and_then(|x| x.as_array())
                        .is_some_and(|a| !a.is_empty());
                }
                note = if verified {
                    "Skill created and verified on /customize/skills".to_string()
                } else {
                    "Clicked Save; skill not yet visible in list (check Customize -> Skills)".to_string()
                };
            } else {
                note = "Filled skill editor but Save button was not clickable or not found".to_string();
            }
        } else if !req.save {
            close_guard.disarm();
            let _ = self.set_window_visible(true);
            let _ = self.focus_tab(tab_id);
            note = "Skill editor opened and pre-filled for manual review/save".to_string();
        } else {
            note = "Could not locate skill editor fields on page".to_string();
        }

        Ok(crate::models::CreateSkillResult {
            ok: applied && (!req.save || saved),
            applied,
            saved,
            verified_in_list: verified,
            name: name.to_string(),
            url: editor_url,
            editor_fields_found: fields_found,
            available_buttons,
            diagnostic_note: note,
        })
    }

    fn delete_skill(&self, name: &str) -> Result<serde_json::Value> {
        let target = name.trim();
        if target.is_empty() {
            anyhow::bail!("skill name cannot be empty");
        }
        let _op_guard = self.customize_op_lock.lock();
        let tab_id = "__customize__";
        let _close_guard = TabCloseGuard::new(self, tab_id);
        let url = "https://gemini.google.com/customize/skills";
        self.ensure_tab(tab_id, url)?;
        let _ = self.proxy.send_event(GuiEvent::NavigateTab {
            conv_id: tab_id.to_string(),
            url: url.to_string(),
        });
        thread::sleep(Duration::from_millis(2200));
        let opened = self.eval_json(tab_id, bridge_js::js_delete_skill_open_menu(target))?;
        if !opened.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) {
            return Ok(serde_json::json!({
                "ok": false,
                "name": target,
                "removed": false,
                "error": opened.get("error").cloned().unwrap_or(serde_json::json!("menu not opened"))
            }));
        }
        thread::sleep(Duration::from_millis(350));
        let c1 = self.eval_json(tab_id, bridge_js::js_delete_skill_confirm())?;
        let mut clicked = c1.get("clicked").and_then(|x| x.as_bool()).unwrap_or(false);
        if clicked {
            thread::sleep(Duration::from_millis(500));
            // Confirm secondary modal dialog if present.
            let _ = self.eval_json(tab_id, bridge_js::js_delete_skill_confirm());
            thread::sleep(Duration::from_millis(1200));
        }
        let still_there = self
            .eval_json(tab_id, bridge_js::js_list_skills(Some(target), false))
            .ok()
            .and_then(|v| {
                v.get("skills")
                    .and_then(|x| x.as_array())
                    .map(|a| a.iter().any(|s| s.get("name").and_then(|n| n.as_str()).is_some_and(|n| n.eq_ignore_ascii_case(target))))
            })
            .unwrap_or(false);
        clicked = clicked && !still_there;
        Ok(serde_json::json!({
            "ok": clicked,
            "name": target,
            "removed": !still_there,
            "diagnostic_note": if clicked { "skill deleted and verified absent" } else { "delete action did not remove skill" }
        }))
    }

    fn list_web_mcps(&self, apps_url: Option<&str>) -> Result<serde_json::Value> {
        let url = match apps_url.filter(|s| !s.trim().is_empty()) {
            Some(u) => validate_gemini_url(u)?,
            None => "https://gemini.google.com/customize/connectors".to_string(),
        };
        let _op_guard = self.customize_op_lock.lock();
        let tab_id = "__customize__";
        let _close_guard = TabCloseGuard::new(self, tab_id);
        self.ensure_tab(tab_id, &url)?;
        let _ = self.proxy.send_event(GuiEvent::NavigateTab {
            conv_id: tab_id.to_string(),
            url: url.clone(),
        });
        thread::sleep(Duration::from_millis(2400));

        let mut res = self.eval_json(tab_id, bridge_js::js_list_web_mcps())?;
        let app_count = res
            .get("apps")
            .and_then(|x| x.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        let custom_avail = res
            .get("custom_add_available")
            .and_then(|x| x.as_bool())
            .unwrap_or(false);
        if app_count == 0 && !custom_avail {
            // Fallback: open /customize/skills and click the "关联应用" tab.
            let _ = self.proxy.send_event(GuiEvent::NavigateTab {
                conv_id: tab_id.to_string(),
                url: "https://gemini.google.com/customize/skills".to_string(),
            });
            thread::sleep(Duration::from_millis(2200));
            let tab_click = self.eval_json(tab_id, bridge_js::js_click_connected_apps_tab())?;
            if tab_click.get("clicked").and_then(|x| x.as_bool()).unwrap_or(false) {
                thread::sleep(Duration::from_millis(1800));
                res = self.eval_json(tab_id, bridge_js::js_list_web_mcps())?;
            }
        }
        Ok(res)
    }

    fn add_web_mcp(
        &self,
        req: &crate::models::AddWebMcpRequest,
    ) -> Result<crate::models::AddWebMcpResult> {
        let server_url = validate_https_url(&req.server_url)?;
        let apps_url = match req.apps_url.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(u) => validate_gemini_url(u)?,
            None => "https://gemini.google.com/customize/connectors".to_string(),
        };
        let _op_guard = self.customize_op_lock.lock();
        let tab_id = "__customize__";
        let mut close_guard = TabCloseGuard::new(self, tab_id);
        self.ensure_tab(tab_id, &apps_url)?;
        let _ = self.proxy.send_event(GuiEvent::NavigateTab {
            conv_id: tab_id.to_string(),
            url: apps_url.clone(),
        });
        thread::sleep(Duration::from_millis(2400));

        let mut open_res = self.eval_json(tab_id, bridge_js::js_open_add_web_mcp_dialog())?;
        if !open_res.get("clicked").and_then(|x| x.as_bool()).unwrap_or(false) {
            let _ = self.proxy.send_event(GuiEvent::NavigateTab {
                conv_id: tab_id.to_string(),
                url: "https://gemini.google.com/customize/skills".to_string(),
            });
            thread::sleep(Duration::from_millis(2200));
            let tab_click = self.eval_json(tab_id, bridge_js::js_click_connected_apps_tab())?;
            if tab_click.get("clicked").and_then(|x| x.as_bool()).unwrap_or(false) {
                thread::sleep(Duration::from_millis(1800));
                open_res = self.eval_json(tab_id, bridge_js::js_open_add_web_mcp_dialog())?;
            }
        }
        if !open_res.get("clicked").and_then(|x| x.as_bool()).unwrap_or(false) {
            let avail: Vec<String> = open_res
                .get("available_buttons")
                .and_then(|x| x.as_array())
                .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                .unwrap_or_default();
            return Ok(crate::models::AddWebMcpResult {
                ok: false,
                applied: false,
                oauth_required: false,
                url: apps_url,
                matched_fields: Vec::new(),
                available_buttons: avail,
                diagnostic_note: "Custom MCP add button not found on Connected Apps page (requires personal account with Custom Apps / MCP rollout)".to_string(),
            });
        }

        thread::sleep(Duration::from_millis(900));
        let has_secrets = req.client_id.is_some()
            || req.client_secret.is_some()
            || req.bearer_token.is_some();
        let secret_nonce = if has_secrets {
            // Expand "Advanced / 高级" first and let Angular mount hidden credential inputs
            // before delivering secrets over WebView2 PostWebMessageAsJson (never in eval JS).
            let _ = self.eval_json(tab_id, bridge_js::js_expand_web_mcp_advanced());
            thread::sleep(Duration::from_millis(350));
            let nonce = uuid::Uuid::new_v4().simple().to_string();
            let reg = self.eval_json(tab_id, bridge_js::js_install_web_mcp_secret_receiver(&nonce))?;
            if reg.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) {
                let msg = json!({
                    "__gwm_mcp_secret_nonce": nonce,
                    "client_id": req.client_id,
                    "client_secret": req.client_secret,
                    "bearer_token": req.bearer_token,
                });
                self.post_web_message_json(tab_id, msg.to_string())?;
                thread::sleep(Duration::from_millis(150));
                Some(nonce)
            } else {
                None
            }
        } else {
            None
        };
        let fill = self.eval_json(
            tab_id,
            bridge_js::js_fill_add_web_mcp_form(
                &server_url,
                req.name.as_deref(),
                req.description.as_deref(),
                secret_nonce.as_deref(),
            ),
        )?;
        let ok = fill.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
        let applied = fill.get("applied").and_then(|x| x.as_bool()).unwrap_or(false);
        let matched_fields: Vec<String> = fill
            .get("matched_fields")
            .and_then(|x| x.as_array())
            .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
            .unwrap_or_default();
        let available_buttons: Vec<String> = fill
            .get("available_buttons")
            .and_then(|x| x.as_array())
            .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
            .unwrap_or_default();

        let mut oauth_required = false;
        let mut cur_url = fill
            .get("url")
            .and_then(|x| x.as_str())
            .unwrap_or(&apps_url)
            .to_string();
        if applied {
            thread::sleep(Duration::from_millis(2000));
            if let Ok(chk) = self.eval_json(tab_id, "JSON.stringify({ url: String(location.href || ''), txt: (document.body ? document.body.innerText : '').slice(0, 1000) })".to_string()) {
                if let Some(u) = chk.get("url").and_then(|x| x.as_str()) {
                    cur_url = u.to_string();
                }
                let txt = chk.get("txt").and_then(|x| x.as_str()).unwrap_or("").to_ascii_lowercase();
                if !cur_url.starts_with("https://gemini.google.com/")
                    || txt.contains("authorize")
                    || txt.contains("approve")
                    || txt.contains("oauth")
                    || txt.contains("授权")
                    || txt.contains("允许访问")
                {
                    oauth_required = true;
                }
            }
        }
        if (oauth_required || !applied) && req.open_for_oauth {
            close_guard.disarm();
            let _ = self.set_window_visible(true);
            let _ = self.focus_tab(tab_id);
        }
        let note = if oauth_required {
            "Submitted custom MCP URL; browser tab focused for user OAuth/consent approval".to_string()
        } else {
            fill.get("diagnostic_note")
                .and_then(|x| x.as_str())
                .unwrap_or("completed custom MCP form attempt")
                .to_string()
        };
        Ok(crate::models::AddWebMcpResult {
            ok,
            applied,
            oauth_required,
            url: cur_url,
            matched_fields,
            available_buttons,
            diagnostic_note: note,
        })
    }

    fn remove_web_mcp(&self, name: &str, apps_url: Option<&str>) -> Result<serde_json::Value> {
        let target = name.trim();
        if target.is_empty() {
            anyhow::bail!("app name cannot be empty");
        }
        let url = match apps_url.filter(|s| !s.trim().is_empty()) {
            Some(u) => validate_gemini_url(u)?,
            None => "https://gemini.google.com/customize/connectors".to_string(),
        };
        let _op_guard = self.customize_op_lock.lock();
        let tab_id = "__customize__";
        let _close_guard = TabCloseGuard::new(self, tab_id);
        self.ensure_tab(tab_id, &url)?;
        let _ = self.proxy.send_event(GuiEvent::NavigateTab {
            conv_id: tab_id.to_string(),
            url,
        });
        thread::sleep(Duration::from_millis(2200));
        let opened = self.eval_json(tab_id, bridge_js::js_remove_web_mcp(target))?;
        if !opened.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) {
            return Ok(serde_json::json!({
                "ok": false,
                "name": target,
                "removed": false,
                "error": opened.get("error").cloned().unwrap_or(serde_json::json!("MCP card not found"))
            }));
        }
        thread::sleep(Duration::from_millis(400));
        let conf = self.eval_json(tab_id, bridge_js::js_delete_skill_confirm())?;
        let clicked = conf.get("clicked").and_then(|x| x.as_bool()).unwrap_or(false);
        Ok(serde_json::json!({
            "ok": clicked,
            "name": target,
            "removed": clicked
        }))
    }

    fn navigate_tab(&self, conv_id: &str, url: &str) -> Result<()> {
        self.proxy
            .send_event(GuiEvent::NavigateTab {
                conv_id: conv_id.to_string(),
                url: url.to_string(),
            })
            .map_err(|_| anyhow::anyhow!("GUI event loop closed"))
    }

    fn probe_url(
        &self,
        url: &str,
        overrides: &SelectorOverrides,
    ) -> Result<DomProbeResult> {
        let valid_url = validate_gemini_url(url)?;
        let _op_guard = self.customize_op_lock.lock();
        let tab_id = "__probe__";
        let _close_guard = TabCloseGuard::new(self, tab_id);
        self.ensure_tab(tab_id, &valid_url)?;
        let _ = self.navigate_tab(tab_id, &valid_url);
        let start = std::time::Instant::now();
        let deadline = start + Duration::from_secs(8);
        let mut refreshed = false;
        let mut last = DomProbeResult {
            url: valid_url.clone(),
            diagnostic_note: Some("Probe timed out before page finished loading".into()),
            ..Default::default()
        };
        thread::sleep(Duration::from_millis(800));
        loop {
            if let Ok(p) = self.probe(tab_id, overrides, None) {
                let hydrated = !p.title.trim().is_empty()
                    || p.input_found
                    || p.logged_in
                    || p.login_wall
                    || p.challenge_wall
                    || p.rate_limited;
                last = p;
                if hydrated && (last.logged_in || last.login_wall || last.challenge_wall || last.rate_limited || start.elapsed() >= Duration::from_millis(2400)) {
                    break;
                }
            }
            if std::time::Instant::now() >= deadline {
                break;
            }
            if !refreshed && start.elapsed() >= Duration::from_secs(4) && last.title.trim().is_empty() && !last.input_found {
                let _ = self.navigate_tab(tab_id, &valid_url);
                refreshed = true;
                thread::sleep(Duration::from_millis(1200));
            } else {
                thread::sleep(Duration::from_millis(600));
            }
        }
        Ok(last)
    }

    fn capture_screenshot(&self, conv_id: &str) -> Result<Vec<u8>> {
        let (tx, rx) = bounded(1);
        self.proxy
            .send_event(GuiEvent::CaptureScreenshot {
                conv_id: conv_id.to_string(),
                reply: tx,
            })
            .map_err(|_| anyhow::anyhow!("GUI event loop closed"))?;
        rx.recv_timeout(Duration::from_secs(15))
            .context("timed out capturing WebView2 screenshot")?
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
    {
        let st = store.clone();
        let dcfg = cfg.drive.clone();
        thread::spawn(move || {
            let status = DriveCollector::new(dcfg).probe_status();
            st.set_drive_probe_status(status);
        });
    }

    let event_loop = EventLoopBuilder::<GuiEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let drive_dl_slot = Arc::new(parking_lot::Mutex::new(None));
    let drive_op_lock = Arc::new(parking_lot::Mutex::new(()));
    let customize_op_lock = Arc::new(parking_lot::Mutex::new(()));
    let driver: Arc<dyn BrowserDriver> = Arc::new(WryDriverHandle {
        proxy: proxy.clone(),
        drive_dl_slot: drive_dl_slot.clone(),
        drive_op_lock,
        customize_op_lock,
        data_dir: cfg.data_dir.clone(),
    });
    let scheduler = Scheduler::new(store.clone(), driver.clone());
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

    // Background boot warmup: pre-load `__login__` tab and hydrate signed-in status so the
    // first `gemini_probe_dom` / `gemini_health` call sees a ready session instead of a blank tab.
    {
        let warm_driver = driver.clone();
        let warm_store = store.clone();
        let warm_url = cfg.gemini_base_url.clone();
        let warm_selectors = cfg.selectors.clone();
        let _ = thread::Builder::new()
            .name("gwm-boot-warmup".into())
            .spawn(move || {
                thread::sleep(Duration::from_millis(600));
                if warm_driver.ensure_tab("__login__", &warm_url).is_err() {
                    return;
                }
                let start = std::time::Instant::now();
                let deadline = start + Duration::from_secs(12);
                let mut refreshed = false;
                while std::time::Instant::now() < deadline {
                    if warm_store.snapshot(bridge_port).logged_in {
                        return;
                    }
                    if let Ok(p) = warm_driver.probe("__login__", &warm_selectors, None) {
                        let ready = (p.logged_in && !p.login_wall)
                            || p.login_wall
                            || p.challenge_wall
                            || p.rate_limited;
                        if ready {
                            warm_store.set_login_state(
                                p.logged_in && !p.login_wall,
                                if p.logged_in && !p.login_wall {
                                    "已登录 / Gemini Web ready".to_string()
                                } else {
                                    p.diagnostic_note.clone().unwrap_or_default()
                                },
                                Some(p),
                            );
                            return;
                        }
                        if !refreshed && start.elapsed() >= Duration::from_secs(5) && !p.input_found {
                            let _ = warm_driver.navigate_tab("__login__", &warm_url);
                            refreshed = true;
                            thread::sleep(Duration::from_millis(1200));
                            continue;
                        }
                    }
                    thread::sleep(Duration::from_millis(700));
                }
            });
    }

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
        .with_devtools(devtools_enabled())
        .with_ipc_handler(move |req| {
            let _ = ipc_proxy.send_event(GuiEvent::ConsoleIpc(req.body().to_string()));
        })
        .build_as_child(&window)
        .context("build vector console WebView")?;

    let window_visible = Arc::new(AtomicBool::new(!start_hidden));
    if start_hidden {
        let _ = console_wv.set_visible(false);
        window.set_visible(false);
    }

    // Reactive snapshot push thread; skips JSON serialization & IPC when window is hidden
    // (and `pause_console_ui_when_hidden` is true) to eliminate unnecessary UI overhead.
    let ui_watch_stop = Arc::new(AtomicBool::new(false));
    {
        let stop_flag = ui_watch_stop.clone();
        let watch_store = store.clone();
        let watch_proxy = proxy.clone();
        let win_vis = window_visible.clone();
        thread::Builder::new()
            .name("gwm-ui-watch".into())
            .spawn(move || {
                let mut last_rev = 0u64;
                while !stop_flag.load(Ordering::SeqCst) {
                    let hidden = !win_vis.load(Ordering::Relaxed);
                    let pause = watch_store.config().pause_console_ui_when_hidden;
                    if hidden && pause {
                        thread::sleep(Duration::from_millis(750));
                        continue;
                    }
                    let rev = watch_store.revision();
                    if rev != last_rev {
                        last_rev = rev;
                        if watch_proxy.send_event(GuiEvent::PushSnapshot).is_err() {
                            break;
                        }
                    }
                    thread::sleep(Duration::from_millis(300));
                }
            })
            .ok();
    }

    let mut tabs: HashMap<String, WebView> = HashMap::new();
    let mut capturing_tabs: HashMap<String, usize> = HashMap::new();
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
                    // Stop painting console & worker WebViews while hidden to reduce CPU/GPU usage.
                    window_visible.store(false, Ordering::Relaxed);
                    let _ = console_wv.set_visible(false);
                    window.set_visible(false);
                    sync_tabs_layer(
                        &console_wv,
                        &tabs,
                        &capturing_tabs,
                        active_tab_id.as_deref(),
                        false,
                        viewport_visible,
                        store.config().render_inactive_tabs,
                        viewport_rect,
                        &store,
                    );
                    store.log(
                        "info",
                        "gui",
                        None,
                        "Console GUI hidden to background; UI rendering paused while daemon remains active",
                    );
                }
                _ => {}
            },
            Event::UserEvent(ev) => match ev {
                GuiEvent::EnsureTab { conv_id, url, reply } => {
                    if tabs.contains_key(&conv_id) {
                        let _ = reply.send(Ok(false));
                        return;
                    }
                    let render_inactive = store.config().render_inactive_tabs;
                    let dl_slot_for_tab = if conv_id == "__drive__" {
                        Some(drive_dl_slot.clone())
                    } else {
                        None
                    };
                    let res = build_embedded_tab(
                        &mut web_context,
                        &window,
                        &conv_id,
                        &url,
                        viewport_rect,
                        render_inactive,
                        proxy.clone(),
                        store.clone(),
                        dl_slot_for_tab,
                    );
                    match res {
                        Ok(wv) => {
                            tabs.insert(conv_id, wv);
                            sync_tabs_layer(
                                &console_wv,
                                &tabs,
                                &capturing_tabs,
                                active_tab_id.as_deref(),
                                window_visible.load(Ordering::Relaxed),
                                viewport_visible,
                                render_inactive,
                                viewport_rect,
                                &store,
                            );
                            let _ = reply.send(Ok(true));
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
                    capturing_tabs.remove(&conv_id);
                    if active_tab_id.as_deref() == Some(conv_id.as_str()) {
                        active_tab_id = None;
                    }
                    sync_tabs_layer(
                        &console_wv,
                        &tabs,
                        &capturing_tabs,
                        active_tab_id.as_deref(),
                        window_visible.load(Ordering::Relaxed),
                        viewport_visible,
                        store.config().render_inactive_tabs,
                        viewport_rect,
                        &store,
                    );
                    let _ = reply.send(Ok(()));
                }
                GuiEvent::FocusTab { conv_id, reply } => {
                    active_tab_id = Some(conv_id.clone());
                    store.set_active_conv(Some(conv_id.clone()));
                    // Explicitly focusing a tab (e.g. login / inspection) reveals the console window.
                    window_visible.store(true, Ordering::Relaxed);
                    let _ = console_wv.set_visible(true);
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
                        &capturing_tabs,
                        active_tab_id.as_deref(),
                        true,
                        viewport_visible,
                        store.config().render_inactive_tabs,
                        viewport_rect,
                        &store,
                    );
                    push_snapshot(&console_wv, &store, bridge_port);
                    let _ = reply.send(Ok(()));
                }
                GuiEvent::SetWindowVisible(vis) => {
                    window_visible.store(vis, Ordering::Relaxed);
                    window.set_visible(vis);
                    sync_tabs_layer(
                        &console_wv,
                        &tabs,
                        &capturing_tabs,
                        active_tab_id.as_deref(),
                        vis,
                        viewport_visible,
                        store.config().render_inactive_tabs,
                        viewport_rect,
                        &store,
                    );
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
                GuiEvent::PostWebMessageJson {
                    conv_id,
                    json_payload,
                    reply,
                } => {
                    if let Some(wv) = tabs.get(&conv_id) {
                        let _ = reply.send(post_webview_json_message(wv, &json_payload));
                    } else {
                        let _ = reply.send(Err(anyhow::anyhow!("tab not found: {conv_id}")));
                    }
                }
                GuiEvent::CaptureScreenshot { conv_id, reply } => {
                    let Some(wv) = tabs.get(&conv_id) else {
                        let _ = reply.send(Err(anyhow::anyhow!("tab not found: {conv_id}")));
                        return;
                    };
                    let already_rendering = (window_visible.load(Ordering::Relaxed)
                        && viewport_visible
                        && active_tab_id.as_deref() == Some(conv_id.as_str()))
                        || store.config().render_inactive_tabs;
                    if already_rendering {
                        capture_webview_png(wv, None, reply);
                    } else {
                        // Un-suspend Chromium compositing inside the still-hidden parent window
                        // and give WebView2 a brief paint window (~450ms) before CapturePreview
                        // so hidden/cold tabs produce a real rendered frame instead of 0x8007139F
                        // or a blank 4 KB solid-white surface.
                        *capturing_tabs.entry(conv_id.clone()).or_insert(0) += 1;
                        sync_tabs_layer(
                            &console_wv,
                            &tabs,
                            &capturing_tabs,
                            active_tab_id.as_deref(),
                            window_visible.load(Ordering::Relaxed),
                            viewport_visible,
                            store.config().render_inactive_tabs,
                            viewport_rect,
                            &store,
                        );
                        let p = proxy.clone();
                        let cid = conv_id.clone();
                        thread::spawn(move || {
                            thread::sleep(Duration::from_millis(450));
                            let _ = p.send_event(GuiEvent::CaptureScreenshotReady {
                                conv_id: cid,
                                reply,
                            });
                        });
                    }
                }
                GuiEvent::CaptureScreenshotReady { conv_id, reply } => {
                    let finish_proxy = proxy.clone();
                    let cid_done = conv_id.clone();
                    let finish_cb: Box<dyn FnOnce() + Send + 'static> = Box::new(move || {
                        let _ = finish_proxy
                            .send_event(GuiEvent::FinishScreenshotCapture { conv_id: cid_done });
                    });
                    if let Some(wv) = tabs.get(&conv_id) {
                        capture_webview_png(wv, Some(finish_cb), reply);
                    } else {
                        finish_cb();
                        let _ = reply.send(Err(anyhow::anyhow!("tab not found: {conv_id}")));
                    }
                }
                GuiEvent::FinishScreenshotCapture { conv_id } => {
                    if let Some(cnt) = capturing_tabs.get_mut(&conv_id) {
                        if *cnt <= 1 {
                            capturing_tabs.remove(&conv_id);
                        } else {
                            *cnt -= 1;
                        }
                    }
                    sync_tabs_layer(
                        &console_wv,
                        &tabs,
                        &capturing_tabs,
                        active_tab_id.as_deref(),
                        window_visible.load(Ordering::Relaxed),
                        viewport_visible,
                        store.config().render_inactive_tabs,
                        viewport_rect,
                        &store,
                    );
                }
                GuiEvent::BeginUiOp { conv_id } => {
                    if tabs.contains_key(&conv_id) {
                        *capturing_tabs.entry(conv_id).or_insert(0) += 1;
                        sync_tabs_layer(
                            &console_wv,
                            &tabs,
                            &capturing_tabs,
                            active_tab_id.as_deref(),
                            window_visible.load(Ordering::Relaxed),
                            viewport_visible,
                            store.config().render_inactive_tabs,
                            viewport_rect,
                            &store,
                        );
                    }
                }
                GuiEvent::EndUiOp { conv_id } => {
                    if let Some(cnt) = capturing_tabs.get_mut(&conv_id) {
                        if *cnt <= 1 {
                            capturing_tabs.remove(&conv_id);
                        } else {
                            *cnt -= 1;
                        }
                    }
                    sync_tabs_layer(
                        &console_wv,
                        &tabs,
                        &capturing_tabs,
                        active_tab_id.as_deref(),
                        window_visible.load(Ordering::Relaxed),
                        viewport_visible,
                        store.config().render_inactive_tabs,
                        viewport_rect,
                        &store,
                    );
                }
                GuiEvent::EvalConsoleJs(script) => {
                    let _ = console_wv.evaluate_script(&script);
                }
                GuiEvent::PushSnapshot => {
                    if window_visible.load(Ordering::Relaxed)
                        || !store.config().pause_console_ui_when_hidden
                    {
                        push_snapshot(&console_wv, &store, bridge_port);
                    }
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
                            window_visible.store(false, Ordering::Relaxed);
                            window.set_visible(false);
                            sync_tabs_layer(
                                &console_wv,
                                &tabs,
                                &capturing_tabs,
                                active_tab_id.as_deref(),
                                false,
                                viewport_visible,
                                store.config().render_inactive_tabs,
                                viewport_rect,
                                &store,
                            );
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
                                &capturing_tabs,
                                active_tab_id.as_deref(),
                                window_visible.load(Ordering::Relaxed),
                                viewport_visible,
                                store.config().render_inactive_tabs,
                                viewport_rect,
                                &store,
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
                                    window_visible.load(Ordering::Relaxed) && viewport_visible,
                                    proxy.clone(),
                                    store.clone(),
                                    None,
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
                                &capturing_tabs,
                                active_tab_id.as_deref(),
                                window_visible.load(Ordering::Relaxed),
                                viewport_visible,
                                store.config().render_inactive_tabs,
                                viewport_rect,
                                &store,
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
                            match scheduler.enqueue_followup(cid, prompt.to_string(), None, Some(true), None, None, None, Vec::new(), Vec::new()) {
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

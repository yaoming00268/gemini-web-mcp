use crate::config::DriveConfig;
use crate::models::DriveArtifactRef;
use anyhow::{Context, Result};
use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriveFileEntry {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub mime_type: String,
    #[serde(default)]
    pub web_url: Option<String>,
    #[serde(default)]
    pub modified_time: Option<String>,
    #[serde(default)]
    pub size: Option<u64>,
}

/// Export plan used when fetching a Google Drive/Docs artifact directly through the
/// authenticated embedded WebView2 session (shares cookies + WinINET proxy; bypasses CLI tunnels).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebViewDrivePlan {
    pub file_id: String,
    pub origin_page_url: String,
    pub export_url: String,
    pub fallback_page_url: Option<String>,
    pub mime_type: String,
    pub export_format: Option<String>,
    pub ext: String,
}

#[derive(Debug, Clone)]
pub struct WebViewDriveDownload {
    pub file_id: String,
    pub title: String,
    pub mime_type: String,
    pub web_url: String,
    pub export_format: Option<String>,
    pub ext: String,
    pub bytes: Vec<u8>,
}

/// Build a WebView2 plan specifically targeting a non-Docs Google Drive file (`/file/d/<id>`).
pub fn build_drive_file_download_plan(file_id: &str) -> WebViewDrivePlan {
    WebViewDrivePlan {
        origin_page_url: format!("https://drive.google.com/file/d/{file_id}/view"),
        export_url: format!(
            "https://drive.usercontent.google.com/download?id={file_id}&export=download&confirm=t"
        ),
        fallback_page_url: None,
        mime_type: "application/octet-stream".to_string(),
        export_format: None,
        ext: "bin".to_string(),
        file_id: file_id.to_string(),
    }
}

/// Returns true when the caller passed a bare Drive file ID rather than a full URL.
pub fn is_bare_drive_id(input: &str) -> bool {
    let trimmed = input.trim();
    !trimmed.is_empty()
        && !trimmed.contains('/')
        && !trimmed.contains(':')
        && !trimmed.contains('?')
}

/// Detect Google Docs/Drive HTTP-200 error, access-denied, or sign-in pages so they
/// are never persisted as `ok: true` artifacts.
pub fn is_google_error_page(title: &str, body_sample: &str, content_type: &str) -> bool {
    let t_low = title.trim().to_ascii_lowercase();
    let title_orig = title.trim();
    let ct_low = content_type.to_ascii_lowercase();
    let sample_low = body_sample.to_ascii_lowercase();

    const ERROR_TITLES_CN: &[&str] = &[
        "网页未找到",
        "找不到文件",
        "无法打开该文件",
        "无法访问该文件",
        "需要访问权限",
        "拒绝访问",
        "登录 - google 账号",
    ];
    if ERROR_TITLES_CN.iter().any(|p| title_orig.contains(p)) {
        return true;
    }
    const ERROR_TITLES_EN: &[&str] = &[
        "page not found",
        "file not found",
        "error 404",
        "404 not found",
        "you need access",
        "access denied",
        "sorry, unable to open",
        "sign in - google accounts",
    ];
    if ERROR_TITLES_EN.iter().any(|p| t_low.contains(p)) {
        return true;
    }

    // For body-level matching, restrict to HTML/text error bodies or short payloads
    // so legitimate long documents mentioning "Page not found" are never rejected.
    let is_small = body_sample.len() < 4096;
    let is_html = ct_low.contains("text/html") || sample_low.contains("<html") || sample_low.contains("<!doctype html");
    if is_small && (is_html || ct_low.contains("text/plain") || ct_low.is_empty()) {
        const ERROR_BODY_CN: &[&str] = &[
            "网页未找到",
            "找不到您请求的文件",
            "抱歉，您请求的文件不存在",
            "无法打开该文件",
            "请检查地址并重试",
            "您无权访问",
            "需要请求访问权限",
        ];
        if ERROR_BODY_CN.iter().any(|p| body_sample.contains(p)) {
            return true;
        }
        const ERROR_BODY_EN: &[&str] = &[
            "sorry, the file you have requested does not exist",
            "make sure that you have the correct url",
            "the requested url was not found on this server",
            "404. that’s an error",
            "404. that's an error",
            "you need access",
            "request access",
        ];
        if ERROR_BODY_EN.iter().any(|p| sample_low.contains(p)) {
            return true;
        }
        if is_html
            && (sample_low.contains("accounts.google.com/servicelogin")
                || sample_low.contains("accounts.google.com/v3/signin"))
        {
            return true;
        }
    }
    false
}

/// Pure classifier mapping a Google Drive/Docs URL or raw file ID into a same-origin
/// WebView2 navigation + export fetch plan (zero CORS issues, carries HttpOnly session cookies).
pub fn build_webview_export_plan(url_or_id: &str, export_format: Option<&str>) -> Result<WebViewDrivePlan> {
    let trimmed = url_or_id.trim();
    let file_id = DriveCollector::extract_file_id(trimmed)
        .ok_or_else(|| anyhow::anyhow!("could not extract Google Drive file ID from '{trimmed}'"))?;
    let lower = trimmed.to_ascii_lowercase();
    let fmt = export_format
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("md")
        .trim()
        .to_ascii_lowercase();

    if lower.contains("docs.google.com/spreadsheets/") {
        let ext = match fmt.as_str() {
            "csv" | "tsv" | "xlsx" | "pdf" => fmt.as_str(),
            _ => "csv",
        };
        Ok(WebViewDrivePlan {
            origin_page_url: format!("https://docs.google.com/spreadsheets/d/{file_id}/htmlview"),
            export_url: format!("https://docs.google.com/spreadsheets/d/{file_id}/export?format={ext}"),
            fallback_page_url: Some(format!("https://docs.google.com/spreadsheets/d/{file_id}/htmlview")),
            mime_type: "application/vnd.google-apps.spreadsheet".to_string(),
            export_format: Some(ext.to_string()),
            ext: ext.to_string(),
            file_id,
        })
    } else if lower.contains("docs.google.com/presentation/") {
        let ext = match fmt.as_str() {
            "pdf" | "pptx" | "txt" => fmt.as_str(),
            _ => "txt",
        };
        Ok(WebViewDrivePlan {
            origin_page_url: format!("https://docs.google.com/presentation/d/{file_id}/preview"),
            export_url: format!("https://docs.google.com/presentation/d/{file_id}/export/{ext}"),
            fallback_page_url: Some(format!("https://docs.google.com/presentation/d/{file_id}/mobilepresent")),
            mime_type: "application/vnd.google-apps.presentation".to_string(),
            export_format: Some(ext.to_string()),
            ext: ext.to_string(),
            file_id,
        })
    } else if lower.contains("docs.google.com/document/") || !lower.contains("drive.google.com/") {
        // Default bare IDs to Google Docs first (Gemini Web writes large outputs as Google Docs).
        let ext = match fmt.as_str() {
            "md" | "txt" | "html" | "docx" | "pdf" => fmt.as_str(),
            _ => "md",
        };
        Ok(WebViewDrivePlan {
            origin_page_url: format!("https://docs.google.com/document/d/{file_id}/mobilebasic"),
            export_url: format!("https://docs.google.com/document/d/{file_id}/export?format={ext}"),
            fallback_page_url: Some(format!("https://docs.google.com/document/d/{file_id}/mobilebasic")),
            mime_type: "application/vnd.google-apps.document".to_string(),
            export_format: Some(ext.to_string()),
            ext: ext.to_string(),
            file_id,
        })
    } else {
        Ok(build_drive_file_download_plan(&file_id))
    }
}

/// Minimal RFC 4648 base64 decoder (zero extra crate dependency).
pub fn decode_base64(input: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for b in input.bytes() {
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => anyhow::bail!("invalid base64 byte: {b}"),
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1u32 << bits) - 1;
        }
    }
    Ok(out)
}

/// Maximum single attachment payload encoded/pasted inline into WebView2 (16 MB).
pub const MAX_ATTACHMENT_BYTES: usize = 16 * 1024 * 1024;

/// Minimal RFC 4648 base64 encoder (zero extra crate dependency).
pub fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
        let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Infer MIME type from filename extension for pasted files and images.
pub fn infer_mime_type(filename: &str) -> &'static str {
    let ext = Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "txt" | "log" => "text/plain",
        "md" | "markdown" => "text/markdown",
        "csv" => "text/csv",
        "tsv" => "text/tab-separated-values",
        "json" => "application/json",
        "xml" => "application/xml",
        "html" | "htm" => "text/html",
        "yaml" | "yml" => "application/yaml",
        "rs" => "text/x-rust",
        "py" => "text/x-python",
        "js" | "mjs" => "text/javascript",
        "ts" | "tsx" => "text/typescript",
        "toml" => "text/plain",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

pub fn save_webview_download(dl: &WebViewDriveDownload, out_dir: &Path) -> Result<DriveArtifactRef> {
    fs::create_dir_all(out_dir)?;
    let safe_stem = sanitize_file_stem(&dl.file_id, &dl.title);
    let ext = dl.ext.trim().trim_start_matches('.').to_ascii_lowercase();
    let filename = if ext.is_empty() || safe_stem.to_ascii_lowercase().ends_with(&format!(".{ext}")) {
        safe_stem
    } else {
        format!("{safe_stem}.{ext}")
    };
    let local_path = out_dir.join(filename);
    fs::write(&local_path, &dl.bytes)
        .with_context(|| format!("write WebView2 drive artifact {:?}", local_path))?;
    let mut hasher = Sha256::new();
    hasher.update(&dl.bytes);
    let sha256 = hex::encode(hasher.finalize());
    Ok(DriveArtifactRef {
        file_id: dl.file_id.clone(),
        name: if dl.title.trim().is_empty() {
            format!("drive_{}", dl.file_id)
        } else {
            dl.title.clone()
        },
        mime_type: dl.mime_type.clone(),
        web_url: Some(dl.web_url.clone()),
        local_path,
        export_format: dl.export_format.clone(),
        size_bytes: dl.bytes.len() as u64,
        sha256,
        collected_at: Utc::now(),
    })
}

fn sanitize_file_stem(file_id: &str, name: &str) -> String {
    let short_id: String = file_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(8)
        .collect();
    let raw_stem: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .take(80)
        .collect();
    let trimmed_stem = raw_stem.trim_matches(['.', '_', ' ']);
    let upper_stem = trimmed_stem.to_ascii_uppercase();
    let is_win_reserved = matches!(
        upper_stem.split('.').next().unwrap_or(""),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if trimmed_stem.is_empty() || is_win_reserved {
        if short_id.is_empty() {
            "drive_file".to_string()
        } else {
            short_id
        }
    } else if short_id.is_empty() {
        trimmed_stem.to_string()
    } else {
        format!("{short_id}_{trimmed_stem}")
    }
}

/// Result of probing the local `gdrive` CLI for binary presence and credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveProbeStatus {
    pub installed: bool,
    pub authenticated: bool,
    pub version: Option<String>,
    pub auth_note: Option<String>,
}

/// Sanitize text extracted from a Google Docs `/mobilebasic` fallback page.
/// Removes Google Docs private-use-area (PUA) code-block markers (`\u{ec03}`/`\u{ec02}`)
/// and normalizes bullets/whitespace. When `target_md` is true, PUA code-block markers
/// are converted into standard triple-backtick fences.
pub fn sanitize_google_docs_text(raw: &str, target_md: bool) -> String {
    let normalized = raw
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\u{00a0}', " ")
        .replace('\u{e907}', "");
    let mut out = String::with_capacity(normalized.len());
    let mut in_code = false;
    for ch in normalized.chars() {
        match ch {
            '\u{ec03}' => {
                if target_md {
                    if !out.is_empty() && !out.ends_with('\n') {
                        out.push('\n');
                    }
                    out.push_str("```\n");
                    in_code = true;
                }
            }
            '\u{ec02}' => {
                if target_md {
                    if in_code {
                        if !out.is_empty() && !out.ends_with('\n') {
                            out.push('\n');
                        }
                        out.push_str("```\n");
                        in_code = false;
                    } else {
                        out.push('\n');
                    }
                }
            }
            '\u{f0b7}' => out.push_str("- "),
            c if ('\u{e000}'..='\u{f8ff}').contains(&c) => {
                // Drop stray Google Docs private-use glyphs.
            }
            c => out.push(c),
        }
    }
    if target_md && in_code {
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("```\n");
    }
    // Collapse 3+ consecutive blank lines outside code blocks while preserving lines.
    static RE_BLANK: OnceLock<Regex> = OnceLock::new();
    let re = RE_BLANK.get_or_init(|| Regex::new(r"\n{3,}").unwrap());
    let collapsed = re.replace_all(&out, "\n\n").trim().to_string();
    if target_md {
        normalize_markdown_fences_and_tables(&collapsed)
    } else {
        collapsed
    }
}

/// Normalize double-wrapped Markdown code fences (` ```\n```rust\n...\n```\n``` `)
/// and insert missing `| --- |` header separator rows on Markdown tables emitted
/// by Google Docs exports.
fn normalize_markdown_fences_and_tables(md: &str) -> String {
    let lines: Vec<&str> = md.lines().collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len() + 8);
    let mut i = 0;
    let mut in_fence = false;
    let mut prev_was_table_row = false;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        // Collapse accidental bare ``` wrapper immediately around an inner ```lang fence.
        if !in_fence && trimmed == "```" {
            if let Some(next_line) = lines.get(i + 1) {
                let nt = next_line.trim();
                if nt.starts_with("```") && nt.len() > 3 {
                    let mut j = i + 2;
                    let mut collapsed_outer = false;
                    while j < lines.len() {
                        if lines[j].trim() == "```" {
                            if lines.get(j + 1).is_some_and(|l| l.trim() == "```") {
                                for inner_line in &lines[(i + 1)..=j] {
                                    out.push((*inner_line).to_string());
                                }
                                i = j + 2;
                                prev_was_table_row = false;
                                collapsed_outer = true;
                            }
                            break;
                        }
                        j += 1;
                    }
                    if collapsed_outer {
                        continue;
                    }
                }
            }
        }

        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            prev_was_table_row = false;
            out.push(line.to_string());
            i += 1;
            continue;
        }

        if !in_fence && is_markdown_table_row(trimmed) {
            out.push(line.to_string());
            if !prev_was_table_row {
                // Insert separator row if next line is another data row rather than a separator.
                if let Some(next_line) = lines.get(i + 1) {
                    let nt = next_line.trim();
                    if is_markdown_table_row(nt) && !is_markdown_table_separator(nt) {
                        let cols = trimmed
                            .trim_matches('|')
                            .split('|')
                            .count()
                            .max(1);
                        let sep = (0..cols)
                            .map(|_| "---")
                            .collect::<Vec<_>>()
                            .join(" | ");
                        out.push(format!("| {sep} |"));
                    }
                }
            }
            prev_was_table_row = true;
            i += 1;
            continue;
        }

        prev_was_table_row = false;
        out.push(line.to_string());
        i += 1;
    }

    out.join("\n")
}

fn is_markdown_table_row(trimmed: &str) -> bool {
    trimmed.starts_with('|') && trimmed.ends_with('|') && trimmed.len() >= 3
}

fn is_markdown_table_separator(trimmed: &str) -> bool {
    if !is_markdown_table_row(trimmed) {
        return false;
    }
    trimmed
        .trim_matches('|')
        .split('|')
        .all(|cell| {
            let c = cell.trim().trim_matches(':');
            !c.is_empty() && c.chars().all(|ch| ch == '-')
        })
}

/// Wrapper around the local `gdrive` CLI (readonly-first policy).
#[derive(Clone)]
pub struct DriveCollector {
    cfg: DriveConfig,
}

impl DriveCollector {
    pub fn new(cfg: DriveConfig) -> Self {
        Self { cfg }
    }

    /// Build process-scoped proxy env vars injected strictly into `gdrive` subprocesses.
    pub fn proxy_env_entries(&self) -> Vec<(&'static str, String)> {
        let Some(raw) = self.cfg.proxy.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
            return Vec::new();
        };
        let p = raw.to_string();
        vec![
            ("HTTP_PROXY", p.clone()),
            ("HTTPS_PROXY", p.clone()),
            ("ALL_PROXY", p.clone()),
            ("http_proxy", p.clone()),
            ("https_proxy", p.clone()),
            ("all_proxy", p),
            ("NO_PROXY", "127.0.0.1,localhost,::1".to_string()),
            ("no_proxy", "127.0.0.1,localhost,::1".to_string()),
        ]
    }

    fn is_cmd_script(bin: &str) -> bool {
        let lower = bin.to_ascii_lowercase();
        cfg!(target_os = "windows") && (lower.ends_with(".cmd") || lower.ends_with(".bat"))
    }

    fn validate_cmd_args(args: &[&str]) -> Result<()> {
        for arg in args {
            if arg.contains(['\r', '\n', '&', '|', '<', '>', '^', '%', '!']) {
                anyhow::bail!(
                    "refusing to pass shell metacharacters through Windows .cmd wrapper (install native gdrive.exe or configure gdrive_bin directly)"
                );
            }
        }
        Ok(())
    }

    fn build_command(&self, args: &[&str]) -> Result<Command> {
        let bin = self.resolve_gdrive_bin();
        let mut cmd = if Self::is_cmd_script(&bin) {
            Self::validate_cmd_args(args)?;
            let mut c = Command::new("cmd.exe");
            c.arg("/D").arg("/C").arg(&bin).args(args);
            c
        } else {
            let mut c = Command::new(&bin);
            c.args(args);
            c
        };
        for (k, v) in self.proxy_env_entries() {
            cmd.env(k, v);
        }
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        Ok(cmd)
    }

    fn run_command_with_timeout(
        &self,
        args: &[&str],
        timeout: std::time::Duration,
    ) -> Result<std::process::Output> {
        let mut cmd = self.build_command(args)?;
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = cmd
            .spawn()
            .with_context(|| format!("failed to spawn '{} {:?}'", self.cfg.gdrive_bin, args))?;

        // Drain stdout & stderr concurrently on background threads to prevent 4KB Windows pipe deadlocks.
        let stdout_handle = child.stdout.take().map(|mut s| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = std::io::Read::read_to_end(&mut s, &mut buf);
                buf
            })
        });
        let stderr_handle = child.stderr.take().map(|mut s| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = std::io::Read::read_to_end(&mut s, &mut buf);
                buf
            })
        });

        let deadline = std::time::Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(st)) => break st,
                Ok(None) => {
                    if std::time::Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        if let Some(h) = stdout_handle {
                            let _ = h.join();
                        }
                        if let Some(h) = stderr_handle {
                            let _ = h.join();
                        }
                        anyhow::bail!(
                            "gdrive {:?} timed out after {}s",
                            args,
                            timeout.as_secs()
                        );
                    }
                    std::thread::sleep(std::time::Duration::from_millis(35));
                }
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    anyhow::bail!("gdrive wait error: {e}");
                }
            }
        };
        let stdout = stdout_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        let stderr = stderr_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        Ok(std::process::Output {
            status,
            stdout,
            stderr,
        })
    }

    pub fn resolve_gdrive_bin(&self) -> String {
        let configured = self.cfg.gdrive_bin.trim();
        if Path::new(configured).is_file() {
            return configured.to_string();
        }
        #[cfg(target_os = "windows")]
        {
            if configured.eq_ignore_ascii_case("gdrive") {
                // 1. Prefer native gdrive.exe on PATH (avoids cmd.exe metacharacter/env expansion).
                if let Some(path_var) = std::env::var_os("PATH") {
                    for dir in std::env::split_paths(&path_var) {
                        let exe = dir.join("gdrive.exe");
                        if exe.is_file() {
                            return exe.to_string_lossy().into_owned();
                        }
                    }
                }
                // 2. Prefer native plugin binary under %USERPROFILE%\.gemini\antigravity\plugin_data\gdrive\bin\gdrive*.exe.
                if let Some(home) = std::env::var_os("USERPROFILE") {
                    let plugin_bin_dir = PathBuf::from(&home)
                        .join(".gemini")
                        .join("antigravity")
                        .join("plugin_data")
                        .join("gdrive")
                        .join("bin");
                    if let Ok(entries) = fs::read_dir(&plugin_bin_dir) {
                        let mut exes: Vec<PathBuf> = entries
                            .flatten()
                            .map(|e| e.path())
                            .filter(|p| {
                                p.is_file()
                                    && p.file_name()
                                        .and_then(|n| n.to_str())
                                        .is_some_and(|n| {
                                            let l = n.to_ascii_lowercase();
                                            l.starts_with("gdrive") && l.ends_with(".exe")
                                        })
                            })
                            .collect();
                        exes.sort();
                        if let Some(latest) = exes.pop() {
                            return latest.to_string_lossy().into_owned();
                        }
                    }
                }
                // 3. Fallback to .cmd/.bat shims on PATH or ~/.gemini/antigravity/bin/gdrive.cmd.
                if let Some(path_var) = std::env::var_os("PATH") {
                    for dir in std::env::split_paths(&path_var) {
                        for name in ["gdrive.cmd", "gdrive.bat"] {
                            let full = dir.join(name);
                            if full.is_file() {
                                return full.to_string_lossy().into_owned();
                            }
                        }
                    }
                }
                if let Some(home) = std::env::var_os("USERPROFILE") {
                    let shim = PathBuf::from(home)
                        .join(".gemini")
                        .join("antigravity")
                        .join("bin")
                        .join("gdrive.cmd");
                    if shim.is_file() {
                        return shim.to_string_lossy().into_owned();
                    }
                }
            } else if let Some(path_var) = std::env::var_os("PATH") {
                for dir in std::env::split_paths(&path_var) {
                    let full = dir.join(configured);
                    if full.is_file() {
                        return full.to_string_lossy().into_owned();
                    }
                }
            }
        }
        configured.to_string()
    }

    /// Probe both binary installation and credential validity (with a bounded 5s timeout).
    pub fn probe_status(&self) -> DriveProbeStatus {
        let (installed, version) = self.probe_version();
        if !installed {
            return DriveProbeStatus {
                installed: false,
                authenticated: false,
                version,
                auth_note: Some("gdrive CLI not installed".to_string()),
            };
        }
        match self.run_command_with_timeout(
            &["readonly", "ls", "--max", "1", "--json"],
            std::time::Duration::from_secs(5),
        ) {
            Ok(o) if o.status.success() => DriveProbeStatus {
                installed: true,
                authenticated: true,
                version,
                auth_note: None,
            },
            Ok(o) => {
                let err = String::from_utf8_lossy(&o.stderr);
                let out_s = String::from_utf8_lossy(&o.stdout);
                let detail = if !err.trim().is_empty() {
                    err.trim().to_string()
                } else {
                    out_s.trim().to_string()
                };
                let truncated: String = detail.chars().take(180).collect();
                DriveProbeStatus {
                    installed: true,
                    authenticated: false,
                    version,
                    auth_note: Some(if truncated.is_empty() {
                        format!("gdrive exited with {:?}", o.status.code())
                    } else {
                        truncated
                    }),
                }
            }
            Err(e) => DriveProbeStatus {
                installed: true,
                authenticated: false,
                version,
                auth_note: Some(e.to_string()),
            },
        }
    }

    pub fn probe_version(&self) -> (bool, Option<String>) {
        let out = self.run_command_with_timeout(&["--version"], std::time::Duration::from_secs(5));
        match out {
            Ok(o) if o.status.success() => {
                let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
                let v = if s.is_empty() {
                    String::from_utf8_lossy(&o.stderr).trim().to_string()
                } else {
                    s
                };
                (true, Some(v))
            }
            Ok(o) => {
                let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
                (false, Some(format!("gdrive error: {err}")))
            }
            Err(e) => (false, Some(format!("gdrive not found: {e}"))),
        }
    }

    fn run_gdrive(&self, args: &[&str]) -> Result<String> {
        let output = self.run_command_with_timeout(args, std::time::Duration::from_secs(60))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            anyhow::bail!(
                "gdrive {:?} failed (exit {:?}): {} {}",
                args,
                output.status.code(),
                stderr.trim(),
                stdout.trim()
            );
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// Extract a Google Drive file ID from either a raw ID or a drive/docs URL.
    pub fn extract_file_id(input: &str) -> Option<String> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return None;
        }
        static RE_URL_D: OnceLock<Regex> = OnceLock::new();
        static RE_URL_ID: OnceLock<Regex> = OnceLock::new();
        static RE_URL_FOLDER: OnceLock<Regex> = OnceLock::new();

        let re_d = RE_URL_D.get_or_init(|| Regex::new(r"/d/([a-zA-Z0-9_-]{10,})").unwrap());
        let re_id = RE_URL_ID.get_or_init(|| Regex::new(r"[?&]id=([a-zA-Z0-9_-]{10,})").unwrap());
        let re_folder =
            RE_URL_FOLDER.get_or_init(|| Regex::new(r"/folders/([a-zA-Z0-9_-]{10,})").unwrap());

        if let Some(c) = re_d.captures(trimmed) {
            return Some(c[1].to_string());
        }
        if let Some(c) = re_folder.captures(trimmed) {
            return Some(c[1].to_string());
        }
        if let Some(c) = re_id.captures(trimmed) {
            return Some(c[1].to_string());
        }
        if !trimmed.starts_with('-')
            && !trimmed.contains('/')
            && !trimmed.contains(' ')
            && trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            && trimmed.len() >= 10
        {
            return Some(trimmed.to_string());
        }
        None
    }

    /// Extract all Drive/Docs URLs mentioned anywhere in text (bare URL, markdown link,
    /// Google redirect wrapper, or surrounded by ASCII/CJK punctuation), deduplicated by file ID.
    pub fn find_drive_urls(text: &str) -> Vec<String> {
        static RE_LINKS: OnceLock<Regex> = OnceLock::new();
        let re = RE_LINKS.get_or_init(|| {
            Regex::new(
                r#"https?://(?:(?:drive|docs)\.google\.com|drive\.usercontent\.google\.com|(?:www\.)?google\.com/url\?)[^\s\)\]>}"'`。，；：！？”’）】」』、》\u{3040}-\u{30FF}\u{3400}-\u{9FFF}]+"#,
            )
            .unwrap()
        });
        let raw: Vec<String> = re.find_iter(text).map(|m| m.as_str().to_string()).collect();
        Self::dedupe_and_normalize_drive_urls(&raw)
    }

    /// Combine Drive/Docs URLs scraped directly from DOM attributes (e.g. `<a href>`, Drive chip cards)
    /// with URLs found anywhere in the plain/markdown reply text, deduplicated preserving order.
    pub fn merge_drive_urls(texts: &[&str], dom_links: &[String]) -> Vec<String> {
        let mut combined: Vec<String> = Vec::new();
        for link in dom_links {
            combined.push(link.clone());
        }
        for text in texts {
            combined.extend(Self::find_drive_urls(text));
        }
        Self::dedupe_and_normalize_drive_urls(&combined)
    }

    /// Returns true if a Drive/Docs URL points to a downloadable/exportable file (not a folder root).
    pub fn is_exportable_drive_url(url: &str) -> bool {
        let lower = url.trim().to_ascii_lowercase();
        if lower.contains("/drive/folders/")
            || lower.contains("/drive/my-drive")
            || lower.contains("/drive/u/") && lower.contains("/folders/")
            || lower.contains("/drive/u/") && lower.contains("/my-drive")
        {
            return false;
        }
        Self::extract_file_id(url).is_some()
    }

    fn dedupe_and_normalize_drive_urls(candidates: &[String]) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen_ids = std::collections::HashSet::new();
        let mut seen_urls = std::collections::HashSet::new();
        for raw in candidates {
            if let Some(clean) = normalize_drive_candidate(raw) {
                if let Some(id) = Self::extract_file_id(&clean) {
                    if seen_ids.insert(id) {
                        seen_urls.insert(clean.clone());
                        out.push(clean);
                    }
                } else if seen_urls.insert(clean.clone()) {
                    out.push(clean);
                }
            }
        }
        out
    }

    /// Search Google Drive via `gdrive readonly search --json` (read-only).
    pub fn search_by_name(&self, name_contains: &str, folder_id: Option<&str>) -> Result<Vec<DriveFileEntry>> {
        let mut args = vec!["readonly", "search", "--name-contains", name_contains];
        let fid_owned = folder_id
            .filter(|s| !s.trim().is_empty())
            .or(self.cfg.folder_id.as_deref())
            .map(String::from);
        if let Some(ref fid) = fid_owned {
            args.push("--parent-id");
            args.push(fid.as_str());
        }
        args.push("--json");
        let raw = self.run_gdrive(&args)?;
        Self::parse_file_list(&raw)
    }

    pub fn list_folder(&self, folder_id: Option<&str>, max: usize) -> Result<Vec<DriveFileEntry>> {
        let mut args = vec!["readonly", "ls"];
        let fid_owned = folder_id
            .filter(|s| !s.trim().is_empty())
            .or(self.cfg.folder_id.as_deref())
            .map(String::from);
        if let Some(ref fid) = fid_owned {
            args.push(fid.as_str());
        }
        let max_s = max.clamp(1, 200).to_string();
        args.push("--max");
        args.push(max_s.as_str());
        args.push("--json");
        let raw = self.run_gdrive(&args)?;
        Self::parse_file_list(&raw)
    }

    pub fn file_info(&self, file_id: &str) -> Result<DriveFileEntry> {
        let raw = self.run_gdrive(&["readonly", "info", file_id, "--json"])?;
        let val: serde_json::Value = serde_json::from_str(&raw)
            .with_context(|| format!("parse gdrive info json: {raw}"))?;
        Ok(Self::value_to_entry(&val))
    }

    /// Download a raw file or export a Google Workspace doc (Docs/Sheets/Slides) into `out_dir`.
    pub fn collect_file(
        &self,
        file_id: &str,
        out_dir: &Path,
        export_format: Option<&str>,
    ) -> Result<DriveArtifactRef> {
        fs::create_dir_all(out_dir)?;
        let info = self.file_info(file_id).unwrap_or_else(|_| DriveFileEntry {
            id: file_id.to_string(),
            name: format!("drive_{file_id}"),
            mime_type: String::new(),
            web_url: Some(format!("https://drive.google.com/file/d/{file_id}/view")),
            modified_time: None,
            size: None,
        });

        let fmt = export_format
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.cfg.default_export_format)
            .trim()
            .to_ascii_lowercase();

        let is_gdoc = info.mime_type.starts_with("application/vnd.google-apps.");
        let safe_stem = sanitize_file_stem(file_id, &info.name);

        let (local_path, used_export) = if is_gdoc {
            let ext = match info.mime_type.as_str() {
                "application/vnd.google-apps.spreadsheet" => match fmt.as_str() {
                    "csv" | "tsv" | "xlsx" | "pdf" => fmt.as_str(),
                    _ => "csv",
                },
                "application/vnd.google-apps.presentation" => match fmt.as_str() {
                    "pdf" | "pptx" | "txt" => fmt.as_str(),
                    _ => "pdf",
                },
                _ => match fmt.as_str() {
                    "md" | "txt" | "html" | "docx" | "pdf" => fmt.as_str(),
                    _ => "md",
                },
            };
            let dest = out_dir.join(format!("{safe_stem}.{ext}"));
            let dest_s = dest.to_string_lossy().to_string();
            self.run_gdrive(&["readonly", "export", file_id, &dest_s, "--format", ext])?;
            (dest, Some(ext.to_string()))
        } else {
            let dest = out_dir.join(if safe_stem.is_empty() {
                format!("{file_id}.bin")
            } else {
                safe_stem
            });
            let dest_s = dest.to_string_lossy().to_string();
            self.run_gdrive(&["readonly", "download", file_id, "--out", &dest_s])?;
            (dest, None)
        };

        let bytes = fs::read(&local_path)
            .with_context(|| format!("read collected drive file {:?}", local_path))?;
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        let sha256 = hex::encode(hasher.finalize());

        Ok(DriveArtifactRef {
            file_id: info.id,
            name: info.name,
            mime_type: info.mime_type,
            web_url: info.web_url,
            local_path,
            export_format: used_export,
            size_bytes: bytes.len() as u64,
            sha256,
            collected_at: Utc::now(),
        })
    }

    /// Resolve a file either by explicit file_id/URL or by searching for `artifact_tag` / query,
    /// then download/export it into `out_dir`.
    pub fn resolve_and_collect(
        &self,
        file_id_or_url: Option<&str>,
        artifact_tag: Option<&str>,
        folder_id: Option<&str>,
        out_dir: &Path,
        export_format: Option<&str>,
    ) -> Result<DriveArtifactRef> {
        if let Some(ref_str) = file_id_or_url.filter(|s| !s.trim().is_empty()) {
            let fid = Self::extract_file_id(ref_str)
                .ok_or_else(|| anyhow::anyhow!("could not extract Google Drive file ID from '{ref_str}'"))?;
            return self.collect_file(&fid, out_dir, export_format);
        }
        let query = artifact_tag
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| anyhow::anyhow!("provide file_id/drive_url or artifact_tag/query"))?;
        let matches = self.search_by_name(query, folder_id)?;
        let first = matches
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("no Google Drive file found matching '{query}'"))?;
        self.collect_file(&first.id, out_dir, export_format)
    }

    pub fn read_text_preview(path: &Path, max_chars: usize) -> String {
        match fs::read_to_string(path) {
            Ok(s) => s.chars().take(max_chars).collect(),
            Err(_) => format!("<binary file at {}>", path.display()),
        }
    }

    fn parse_file_list(raw: &str) -> Result<Vec<DriveFileEntry>> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let val: serde_json::Value =
            serde_json::from_str(trimmed).with_context(|| format!("parse gdrive json: {trimmed}"))?;
        let arr = if let Some(a) = val.as_array() {
            a.clone()
        } else if let Some(a) = val.get("files").and_then(|x| x.as_array()) {
            a.clone()
        } else if let Some(a) = val.get("items").and_then(|x| x.as_array()) {
            a.clone()
        } else {
            return Ok(vec![Self::value_to_entry(&val)]);
        };
        Ok(arr.iter().map(Self::value_to_entry).collect())
    }

    fn value_to_entry(v: &serde_json::Value) -> DriveFileEntry {
        DriveFileEntry {
            id: v.get("id").and_then(|x| x.as_str()).unwrap_or_default().to_string(),
            name: v.get("name").and_then(|x| x.as_str()).unwrap_or_default().to_string(),
            mime_type: v
                .get("mimeType")
                .or_else(|| v.get("mime_type"))
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .to_string(),
            web_url: v
                .get("webViewLink")
                .or_else(|| v.get("web_url"))
                .or_else(|| v.get("url"))
                .and_then(|x| x.as_str())
                .map(String::from),
            modified_time: v
                .get("modifiedTime")
                .or_else(|| v.get("modified_time"))
                .and_then(|x| x.as_str())
                .map(String::from),
            size: v.get("size").and_then(|x| {
                x.as_u64()
                    .or_else(|| x.as_str().and_then(|s| s.parse::<u64>().ok()))
            }),
        }
    }
}

pub fn ensure_artifact_subdir(data_dir: &Path) -> PathBuf {
    let p = data_dir.join("artifacts").join("drive");
    let _ = fs::create_dir_all(&p);
    p
}

fn percent_decode_url_param(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                    continue;
                }
                out.push(b'%');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn is_drive_host_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .unwrap_or("");
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    host == "drive.google.com"
        || host == "docs.google.com"
        || host == "drive.usercontent.google.com"
}

fn unwrap_google_redirect(url: &str) -> Option<String> {
    let lower = url.to_ascii_lowercase();
    let is_redir = lower.starts_with("https://www.google.com/url?")
        || lower.starts_with("http://www.google.com/url?")
        || lower.starts_with("https://google.com/url?")
        || lower.starts_with("http://google.com/url?");
    if !is_redir {
        return None;
    }
    let query = url.split_once('?')?.1;
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=')?;
        if k.eq_ignore_ascii_case("q") || k.eq_ignore_ascii_case("url") {
            let decoded = percent_decode_url_param(v.split('#').next().unwrap_or(v));
            if is_drive_host_url(&decoded) {
                return Some(decoded);
            }
        }
    }
    None
}

fn normalize_drive_candidate(raw: &str) -> Option<String> {
    let mut s = raw.trim().to_string();
    if s.is_empty() {
        return None;
    }
    // Strip trailing ASCII/CJK punctuation & markdown delimiters glued to a URL in prose.
    loop {
        let trimmed = s.trim_end_matches(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"' | '`' | '*' | '_' | ')' | ']'
                        | '>' | '}' | '。' | '，' | '；' | '：' | '！' | '？' | '”' | '’' | '）'
                        | '】' | '」' | '』' | '、' | '》'
                )
        });
        if trimmed.len() == s.len() {
            break;
        }
        s = trimmed.to_string();
    }
    if let Some(unwrapped) = unwrap_google_redirect(&s) {
        s = unwrapped;
    }
    if is_drive_host_url(&s) {
        Some(s)
    } else {
        None
    }
}

/// Bundle readable text/source files in `dir` into a single Markdown attachment
/// (directory tree + fenced source blocks), skipping build/VCS dirs and enforcing `max_bytes`.
pub fn pack_dir_to_markdown(dir: &Path, out_path: &Path, max_bytes: usize) -> Result<(usize, usize, bool)> {
    let cap = max_bytes.clamp(1024, MAX_ATTACHMENT_BYTES);
    let mut files: Vec<PathBuf> = Vec::new();
    collect_packable_files(dir, &mut files)?;
    files.sort();

    let mut out = String::from("# Packed Repository Context\n\n## File Tree\n\n");
    for f in &files {
        if let Ok(rel) = f.strip_prefix(dir) {
            out.push_str(&format!("- `{}`\n", rel.to_string_lossy().replace('\\', "/")));
        }
    }
    out.push_str("\n## Files\n\n");

    let mut packed_count = 0usize;
    let mut truncated = false;
    for f in &files {
        let rel = f
            .strip_prefix(dir)
            .unwrap_or(f)
            .to_string_lossy()
            .replace('\\', "/");
        let bytes = match fs::read(f) {
            Ok(b) => b,
            Err(_) => continue,
        };
        if bytes.contains(&0) {
            continue;
        }
        let text = match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(_) => continue,
        };
        let lang = f
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let fence = if text.contains("```") { "````" } else { "```" };
        let section = format!("### `{rel}`\n\n{fence}{lang}\n{text}\n{fence}\n\n");
        if out.len() + section.len() > cap {
            truncated = true;
            break;
        }
        out.push_str(&section);
        packed_count += 1;
    }

    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(out_path, out.as_bytes())
        .with_context(|| format!("write packed context bundle {}", out_path.display()))?;
    Ok((packed_count, out.len(), truncated))
}

fn collect_packable_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir).with_context(|| format!("read dir {}", dir.display()))? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let ft = entry.file_type()?;
        if ft.is_dir() {
            if matches!(
                name.as_str(),
                ".git" | "target" | "node_modules" | "__pycache__" | "dist" | "build" | ".venv" | "venv"
            ) {
                continue;
            }
            collect_packable_files(&path, out)?;
        } else if ft.is_file() {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if matches!(
                ext.as_str(),
                "rs" | "py" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "go" | "java" | "kt"
                    | "cs" | "c" | "h" | "cpp" | "hpp" | "toml" | "json" | "yaml" | "yml"
                    | "md" | "txt" | "ps1" | "sh" | "sql" | "html" | "css"
            ) && !matches!(name.as_str(), "Cargo.lock" | "package-lock.json" | "pnpm-lock.yaml")
            {
                out.push(path);
            }
        }
    }
    Ok(())
}

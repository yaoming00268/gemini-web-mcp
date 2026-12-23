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
        Ok(WebViewDrivePlan {
            origin_page_url: format!("https://drive.google.com/file/d/{file_id}/view"),
            export_url: format!("https://drive.google.com/uc?export=download&id={file_id}"),
            fallback_page_url: None,
            mime_type: "application/octet-stream".to_string(),
            export_format: None,
            ext: "bin".to_string(),
            file_id,
        })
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

    fn build_command(&self, args: &[&str]) -> Command {
        let bin = self.resolve_gdrive_bin();
        let lower = bin.to_ascii_lowercase();
        let mut cmd = if cfg!(target_os = "windows")
            && (lower.ends_with(".cmd") || lower.ends_with(".bat"))
        {
            let mut c = Command::new("cmd.exe");
            c.arg("/C").arg(&bin).args(args);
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
        cmd
    }

    fn resolve_gdrive_bin(&self) -> String {
        let configured = self.cfg.gdrive_bin.trim();
        if Path::new(configured).is_file() {
            return configured.to_string();
        }
        #[cfg(target_os = "windows")]
        {
            let candidates = if configured.eq_ignore_ascii_case("gdrive") {
                vec!["gdrive.exe", "gdrive.cmd", "gdrive.bat"]
            } else {
                vec![configured]
            };
            if let Some(path_var) = std::env::var_os("PATH") {
                for dir in std::env::split_paths(&path_var) {
                    for name in &candidates {
                        let full = dir.join(name);
                        if full.is_file() {
                            return full.to_string_lossy().into_owned();
                        }
                    }
                }
            }
            if configured.eq_ignore_ascii_case("gdrive") {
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
            }
        }
        configured.to_string()
    }

    pub fn probe_version(&self) -> (bool, Option<String>) {
        let out = self.build_command(&["--version"]).output();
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
        let output = self
            .build_command(args)
            .output()
            .with_context(|| format!("failed to spawn '{} {:?}'", self.cfg.gdrive_bin, args))?;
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

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// Controls how aggressively the prompt phrasing itself is softened from
/// robotic templates into natural human prose before typing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum HumanizeMode {
    /// Preserve prompt text verbatim (still uses human-like typing cadence).
    None,
    /// Lightly strip redundant markdown/XML robotic framing while keeping
    /// code blocks, URLs, paths, and all explicit instructions intact.
    #[default]
    Light,
    /// Reframe rigid key-value/bulleted task prompts into natural conversational
    /// paragraphs while preserving code blocks, URLs, and constraints verbatim.
    Natural,
}

impl HumanizeMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "none" | "raw" | "off" => Some(Self::None),
            "light" | "mild" => Some(Self::Light),
            "natural" | "human" | "conversational" => Some(Self::Natural),
            _ => None,
        }
    }
}

/// Named input cadence presets controlling clipboard paste vs human-like typing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TypingPreset {
    /// Default fast path: brief Bézier pointer glide + single ClipboardEvent('paste')
    /// + short pre-submit review pause (~1s total instead of minutes of typing).
    #[default]
    Paste,
    /// Balanced natural speed (~300 CPM, occasional brief pauses, 1.5% typo fix).
    Natural,
    /// Slower deliberate typing (~200 CPM, longer thinking pauses, 1.0% typo fix).
    Careful,
    /// Experienced fast typist (~440 CPM, shorter pauses, 0.8% typo fix).
    Brisk,
    /// Extra cautious anti-burst cadence (~155 CPM, frequent micro-pauses, 2.0% typo fix).
    Stealth,
}

impl TypingPreset {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "paste" | "clipboard" | "fast_paste" => Some(Self::Paste),
            "natural" | "default" => Some(Self::Natural),
            "careful" | "slow" => Some(Self::Careful),
            "brisk" | "fast" => Some(Self::Brisk),
            "stealth" | "safe" => Some(Self::Stealth),
            _ => None,
        }
    }

    pub fn profile(&self) -> TypingProfile {
        match self {
            Self::Paste => TypingProfile {
                preset: *self,
                base_cpm: 6000,
                jitter_ratio: 0.15,
                punctuation_pause_ms: (0, 0),
                sentence_pause_ms: (0, 0),
                newline_pause_ms: (0, 0),
                thinking_pause_prob: 0.0,
                thinking_pause_ms: (0, 0),
                typo_prob: 0.0,
                ime_chunk_chars: (1, 1),
                ime_compose_ms: (0, 0),
                pre_submit_pause_ms: (450, 950),
                bezier_move_steps: 6,
            },
            Self::Natural => TypingProfile {
                preset: *self,
                base_cpm: 300,
                jitter_ratio: 0.42,
                punctuation_pause_ms: (190, 480),
                sentence_pause_ms: (360, 860),
                newline_pause_ms: (550, 1280),
                thinking_pause_prob: 0.045,
                thinking_pause_ms: (420, 1550),
                typo_prob: 0.015,
                ime_chunk_chars: (1, 4),
                ime_compose_ms: (130, 390),
                pre_submit_pause_ms: (650, 1750),
                bezier_move_steps: 14,
            },
            Self::Careful => TypingProfile {
                preset: *self,
                base_cpm: 200,
                jitter_ratio: 0.48,
                punctuation_pause_ms: (260, 620),
                sentence_pause_ms: (500, 1180),
                newline_pause_ms: (780, 1650),
                thinking_pause_prob: 0.065,
                thinking_pause_ms: (650, 2100),
                typo_prob: 0.010,
                ime_chunk_chars: (1, 3),
                ime_compose_ms: (180, 490),
                pre_submit_pause_ms: (950, 2300),
                bezier_move_steps: 18,
            },
            Self::Brisk => TypingProfile {
                preset: *self,
                base_cpm: 440,
                jitter_ratio: 0.36,
                punctuation_pause_ms: (120, 320),
                sentence_pause_ms: (240, 580),
                newline_pause_ms: (380, 860),
                thinking_pause_prob: 0.025,
                thinking_pause_ms: (280, 920),
                typo_prob: 0.008,
                ime_chunk_chars: (2, 5),
                ime_compose_ms: (90, 260),
                pre_submit_pause_ms: (450, 1150),
                bezier_move_steps: 10,
            },
            Self::Stealth => TypingProfile {
                preset: *self,
                base_cpm: 155,
                jitter_ratio: 0.55,
                punctuation_pause_ms: (320, 780),
                sentence_pause_ms: (620, 1520),
                newline_pause_ms: (920, 2100),
                thinking_pause_prob: 0.085,
                thinking_pause_ms: (750, 2600),
                typo_prob: 0.020,
                ime_chunk_chars: (1, 3),
                ime_compose_ms: (210, 580),
                pre_submit_pause_ms: (1200, 2900),
                bezier_move_steps: 22,
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TypingProfile {
    pub preset: TypingPreset,
    pub base_cpm: u32,
    pub jitter_ratio: f64,
    pub punctuation_pause_ms: (u64, u64),
    pub sentence_pause_ms: (u64, u64),
    pub newline_pause_ms: (u64, u64),
    pub thinking_pause_prob: f64,
    pub thinking_pause_ms: (u64, u64),
    pub typo_prob: f64,
    pub ime_chunk_chars: (usize, usize),
    pub ime_compose_ms: (u64, u64),
    pub pre_submit_pause_ms: (u64, u64),
    pub bezier_move_steps: usize,
}

impl Default for TypingProfile {
    fn default() -> Self {
        TypingPreset::Paste.profile()
    }
}

/// Optional CSS selector overrides so users can adapt if Gemini Web changes DOM.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SelectorOverrides {
    pub input_box: Vec<String>,
    pub send_button: Vec<String>,
    pub stop_button: Vec<String>,
    pub response_container: Vec<String>,
    pub mode_button: Vec<String>,
    pub new_chat_button: Vec<String>,
}

/// Google Drive offload configuration for large subtask outputs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriveConfig {
    pub enabled: bool,
    pub gdrive_bin: String,
    /// Optional per-process proxy URL injected ONLY into spawned `gdrive` subprocesses
    /// (e.g. `http://127.0.0.1:8086`), avoiding any global/system proxy changes.
    #[serde(default)]
    pub proxy: Option<String>,
    pub folder_id: Option<String>,
    pub folder_name: String,
    /// When `drive_output = auto`, append Drive-export instructions if estimated
    /// output exceeds this threshold or prompt explicitly hints at large artifacts.
    pub auto_threshold_chars: usize,
    pub default_export_format: String,
    pub poll_interval_secs: u64,
    pub poll_max_attempts: u32,
}

impl Default for DriveConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            gdrive_bin: "gdrive".to_string(),
            proxy: None,
            folder_id: None,
            folder_name: "GeminiWebMCP-Outputs".to_string(),
            auto_threshold_chars: 16_000,
            default_export_format: "md".to_string(),
            poll_interval_secs: 5,
            poll_max_attempts: 12,
        }
    }
}

pub const DEFAULT_MAX_CONCURRENCY: usize = 6;
pub const MAX_CONCURRENCY_CAP: usize = 12;
pub const DEFAULT_WAIT_TIMEOUT_SECS: u64 = 240;
pub const DEFAULT_MAX_SYNC_WAIT_SECS: u64 = 300;
pub const HARD_MAX_SYNC_WAIT_SECS: u64 = 600;

fn default_wait_timeout_secs() -> u64 {
    DEFAULT_WAIT_TIMEOUT_SECS
}

fn default_max_sync_wait_secs() -> u64 {
    DEFAULT_MAX_SYNC_WAIT_SECS
}

/// Top-level persistent configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub bridge_host: String,
    pub bridge_port: u16,
    pub data_dir: PathBuf,
    pub profile_dir: PathBuf,
    pub gemini_base_url: String,
    pub max_concurrency: usize,
    pub launch_stagger_ms: (u64, u64),
    pub default_task_mode: String,
    #[serde(default)]
    pub default_model: Option<String>,
    pub default_humanize_mode: HumanizeMode,
    pub typing_profile: TypingProfile,
    pub default_keep_context: bool,
    pub default_auto_delete_on_collect: bool,
    pub response_stable_ms: u64,
    pub default_timeout_secs: u64,
    #[serde(default = "default_wait_timeout_secs")]
    pub default_wait_timeout_secs: u64,
    #[serde(default = "default_max_sync_wait_secs")]
    pub max_sync_wait_secs: u64,
    pub auto_start_gui: bool,
    /// When false (default), background/hidden worker WebViews stop GPU UI painting (`put_IsVisible(false)`).
    #[serde(default)]
    pub render_inactive_tabs: bool,
    /// When true (default), stop pushing live JSON snapshots to the console WebView while the window is hidden.
    #[serde(default = "default_true")]
    pub pause_console_ui_when_hidden: bool,
    pub max_crash_retries: u32,
    pub max_inline_response_chars: usize,
    pub drive: DriveConfig,
    pub selectors: SelectorOverrides,
}

fn default_true() -> bool {
    true
}

impl Default for AppConfig {
    fn default() -> Self {
        let base = default_data_dir();
        let profile = base.join("webview-profile");
        Self {
            bridge_host: "127.0.0.1".to_string(),
            bridge_port: 17865,
            data_dir: base,
            profile_dir: profile,
            gemini_base_url: "https://gemini.google.com/app".to_string(),
            max_concurrency: DEFAULT_MAX_CONCURRENCY,
            launch_stagger_ms: (800, 2000),
            default_task_mode: "task".to_string(),
            default_model: Some("auto_high".to_string()),
            default_humanize_mode: HumanizeMode::Light,
            typing_profile: TypingProfile::default(),
            default_keep_context: false,
            default_auto_delete_on_collect: true,
            response_stable_ms: 2800,
            default_timeout_secs: 480,
            default_wait_timeout_secs: DEFAULT_WAIT_TIMEOUT_SECS,
            max_sync_wait_secs: DEFAULT_MAX_SYNC_WAIT_SECS,
            auto_start_gui: true,
            render_inactive_tabs: false,
            pause_console_ui_when_hidden: true,
            max_crash_retries: 2,
            max_inline_response_chars: 12_000,
            drive: DriveConfig::default(),
            selectors: SelectorOverrides::default(),
        }
    }
}

pub fn default_data_dir() -> PathBuf {
    if let Ok(env_dir) = std::env::var("GWM_DATA_DIR") {
        let trimmed = env_dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("gemini-web-mcp")
}

/// Strip optional UTF-8 BOM emitted by PowerShell 5.1 `Set-Content -Encoding UTF8`.
pub fn strip_bom(s: &str) -> &str {
    s.strip_prefix('\u{feff}').unwrap_or(s)
}

fn is_loopback_host(host: &str) -> bool {
    matches!(
        host.trim().to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "::1" | "[::1]"
    )
}

fn is_http_url(url_s: &str) -> bool {
    match url::Url::parse(url_s.trim()) {
        Ok(u) => matches!(u.scheme(), "http" | "https") && u.host_str().is_some(),
        Err(_) => false,
    }
}

fn is_proxy_url(url_s: &str) -> bool {
    match url::Url::parse(url_s.trim()) {
        Ok(u) => {
            matches!(u.scheme(), "http" | "https" | "socks5" | "socks5h") && u.host_str().is_some()
        }
        Err(_) => false,
    }
}

impl AppConfig {
    pub fn config_path(data_dir: &Path) -> PathBuf {
        data_dir.join("config.json")
    }

    pub fn daemon_info_path(data_dir: &Path) -> PathBuf {
        data_dir.join("daemon.json")
    }

    pub fn state_path(data_dir: &Path) -> PathBuf {
        data_dir.join("state.json")
    }

    pub fn artifacts_dir(data_dir: &Path) -> PathBuf {
        data_dir.join("artifacts")
    }

    pub fn ensure_dirs(&self) -> Result<()> {
        fs::create_dir_all(&self.data_dir)
            .with_context(|| format!("create data dir {:?}", self.data_dir))?;
        fs::create_dir_all(&self.profile_dir)
            .with_context(|| format!("create profile dir {:?}", self.profile_dir))?;
        fs::create_dir_all(Self::artifacts_dir(&self.data_dir))
            .with_context(|| "create artifacts dir")?;
        Ok(())
    }

    pub fn load_or_create(data_dir: Option<PathBuf>) -> Result<Self> {
        let dir = data_dir.unwrap_or_else(default_data_dir);
        let path = Self::config_path(&dir);
        if path.exists() {
            let raw = fs::read_to_string(&path)
                .with_context(|| format!("read config {:?}", path))?;
            let mut cfg: AppConfig = serde_json::from_str(strip_bom(&raw))
                .with_context(|| format!("parse config {:?}", path))?;
            cfg.sanitize();
            cfg.ensure_dirs()?;
            Ok(cfg)
        } else {
            let mut cfg = Self {
                data_dir: dir.clone(),
                profile_dir: dir.join("webview-profile"),
                ..Self::default()
            };
            cfg.sanitize();
            cfg.ensure_dirs()?;
            cfg.save()?;
            Ok(cfg)
        }
    }

    pub fn save(&self) -> Result<()> {
        fs::create_dir_all(&self.data_dir)?;
        let path = Self::config_path(&self.data_dir);
        let tmp = self.data_dir.join(format!("config.{}.tmp", uuid::Uuid::new_v4().simple()));
        let content = serde_json::to_string_pretty(self)?;
        fs::write(&tmp, content)?;
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// Enforce safe operational bounds so bad config values can never cause panics or runaway tabs.
    pub fn sanitize(&mut self) {
        self.max_concurrency = self.max_concurrency.clamp(1, MAX_CONCURRENCY_CAP);
        self.typing_profile.base_cpm = self.typing_profile.base_cpm.clamp(60, 1200);
        if !self.typing_profile.jitter_ratio.is_finite() {
            self.typing_profile.jitter_ratio = TypingProfile::default().jitter_ratio;
        }
        self.typing_profile.jitter_ratio = self.typing_profile.jitter_ratio.clamp(0.05, 1.0);
        if !self.typing_profile.typo_prob.is_finite() {
            self.typing_profile.typo_prob = TypingProfile::default().typo_prob;
        }
        self.typing_profile.typo_prob = self.typing_profile.typo_prob.clamp(0.0, 0.08);
        if !self.typing_profile.thinking_pause_prob.is_finite() {
            self.typing_profile.thinking_pause_prob =
                TypingProfile::default().thinking_pause_prob;
        }
        self.typing_profile.thinking_pause_prob =
            self.typing_profile.thinking_pause_prob.clamp(0.0, 0.35);
        self.typing_profile.ime_chunk_chars.0 = self.typing_profile.ime_chunk_chars.0.max(1);
        self.typing_profile.ime_chunk_chars.1 = self
            .typing_profile
            .ime_chunk_chars
            .1
            .max(self.typing_profile.ime_chunk_chars.0)
            .min(8);
        self.typing_profile.bezier_move_steps = self.typing_profile.bezier_move_steps.clamp(4, 48);
        if self.launch_stagger_ms.1 < self.launch_stagger_ms.0 {
            self.launch_stagger_ms.1 = self.launch_stagger_ms.0;
        }
        if self.typing_profile.punctuation_pause_ms.1 < self.typing_profile.punctuation_pause_ms.0 {
            self.typing_profile.punctuation_pause_ms.1 = self.typing_profile.punctuation_pause_ms.0;
        }
        if self.typing_profile.sentence_pause_ms.1 < self.typing_profile.sentence_pause_ms.0 {
            self.typing_profile.sentence_pause_ms.1 = self.typing_profile.sentence_pause_ms.0;
        }
        if self.typing_profile.newline_pause_ms.1 < self.typing_profile.newline_pause_ms.0 {
            self.typing_profile.newline_pause_ms.1 = self.typing_profile.newline_pause_ms.0;
        }
        if self.typing_profile.thinking_pause_ms.1 < self.typing_profile.thinking_pause_ms.0 {
            self.typing_profile.thinking_pause_ms.1 = self.typing_profile.thinking_pause_ms.0;
        }
        if self.typing_profile.ime_compose_ms.1 < self.typing_profile.ime_compose_ms.0 {
            self.typing_profile.ime_compose_ms.1 = self.typing_profile.ime_compose_ms.0;
        }
        if self.typing_profile.pre_submit_pause_ms.1 < self.typing_profile.pre_submit_pause_ms.0 {
            self.typing_profile.pre_submit_pause_ms.1 = self.typing_profile.pre_submit_pause_ms.0;
        }
        self.response_stable_ms = self.response_stable_ms.clamp(800, 60_000);
        self.default_timeout_secs = self.default_timeout_secs.clamp(15, 3600);
        self.default_wait_timeout_secs = self
            .default_wait_timeout_secs
            .clamp(15, HARD_MAX_SYNC_WAIT_SECS);
        self.max_sync_wait_secs = self.max_sync_wait_secs.clamp(30, HARD_MAX_SYNC_WAIT_SECS);
        if self.default_wait_timeout_secs > self.max_sync_wait_secs {
            self.default_wait_timeout_secs = self.max_sync_wait_secs;
        }
        self.max_inline_response_chars = self.max_inline_response_chars.clamp(256, 200_000);
        if self.default_task_mode.trim().is_empty() {
            self.default_task_mode = "task".to_string();
        }
        if !is_loopback_host(&self.bridge_host) {
            self.bridge_host = "127.0.0.1".to_string();
        }
        if !is_http_url(&self.gemini_base_url) {
            self.gemini_base_url = "https://gemini.google.com/app".to_string();
        }
        if self.drive.gdrive_bin.trim().is_empty() {
            self.drive.gdrive_bin = "gdrive".to_string();
        }
        if let Some(ref p) = self.drive.proxy {
            let trimmed = p.trim();
            if trimmed.is_empty() || !is_proxy_url(trimmed) {
                self.drive.proxy = None;
            } else {
                self.drive.proxy = Some(trimmed.to_string());
            }
        }
        if self.drive.default_export_format.trim().is_empty() {
            self.drive.default_export_format = "md".to_string();
        }
        self.drive.poll_interval_secs = self.drive.poll_interval_secs.clamp(1, 60);
        self.drive.poll_max_attempts = self.drive.poll_max_attempts.clamp(1, 60);
    }

    pub fn apply_patch(&mut self, patch: &serde_json::Value) -> Result<()> {
        if let Some(v) = patch.get("bridge_host").and_then(|x| x.as_str()) {
            if !is_loopback_host(v) {
                anyhow::bail!("bridge_host must be loopback (127.0.0.1, localhost, or ::1)");
            }
            self.bridge_host = v.trim().to_string();
        }
        if let Some(v) = patch.get("max_concurrency").and_then(|x| x.as_u64()) {
            self.max_concurrency = v as usize;
        }
        if let Some(v) = patch.get("default_task_mode").and_then(|x| x.as_str()) {
            if v.trim().is_empty() {
                anyhow::bail!("default_task_mode cannot be empty");
            }
            self.default_task_mode = v.trim().to_string();
        }
        if let Some(v) = patch.get("default_humanize_mode").and_then(|x| x.as_str()) {
            if let Some(m) = HumanizeMode::parse(v) {
                self.default_humanize_mode = m;
            } else {
                anyhow::bail!("invalid default_humanize_mode: {v}");
            }
        }
        if let Some(v) = patch.get("typing_preset").and_then(|x| x.as_str()) {
            if let Some(p) = TypingPreset::parse(v) {
                self.typing_profile = p.profile();
            } else {
                anyhow::bail!("invalid typing_preset: {v}");
            }
        }
        if let Some(v) = patch.get("base_cpm").and_then(|x| x.as_u64()) {
            self.typing_profile.base_cpm = v as u32;
        }
        if let Some(v) = patch.get("typo_prob") {
            let f = v
                .as_f64()
                .ok_or_else(|| anyhow::anyhow!("typo_prob must be a finite number"))?;
            if !f.is_finite() {
                anyhow::bail!("typo_prob must be finite");
            }
            self.typing_profile.typo_prob = f;
        }
        if let Some(v) = patch.get("default_keep_context").and_then(|x| x.as_bool()) {
            self.default_keep_context = v;
        }
        if let Some(v) = patch
            .get("default_auto_delete_on_collect")
            .and_then(|x| x.as_bool())
        {
            self.default_auto_delete_on_collect = v;
        }
        if let Some(v) = patch.get("response_stable_ms").and_then(|x| x.as_u64()) {
            self.response_stable_ms = v;
        }
        if let Some(v) = patch.get("default_timeout_secs").and_then(|x| x.as_u64()) {
            self.default_timeout_secs = v;
        }
        if let Some(v) = patch.get("default_wait_timeout_secs") {
            let n = v
                .as_u64()
                .ok_or_else(|| anyhow::anyhow!("default_wait_timeout_secs must be a non-negative integer"))?;
            self.default_wait_timeout_secs = n;
        }
        if let Some(v) = patch.get("max_sync_wait_secs") {
            let n = v
                .as_u64()
                .ok_or_else(|| anyhow::anyhow!("max_sync_wait_secs must be a non-negative integer"))?;
            self.max_sync_wait_secs = n;
        }
        if let Some(v) = patch.get("auto_start_gui").and_then(|x| x.as_bool()) {
            self.auto_start_gui = v;
        }
        if let Some(v) = patch.get("render_inactive_tabs").and_then(|x| x.as_bool()) {
            self.render_inactive_tabs = v;
        }
        if let Some(v) = patch.get("pause_console_ui_when_hidden").and_then(|x| x.as_bool()) {
            self.pause_console_ui_when_hidden = v;
        }
        if let Some(v) = patch.get("default_model").or_else(|| patch.get("model")) {
            if v.is_null() {
                self.default_model = None;
            } else if let Some(s) = v.as_str() {
                let t = s.trim();
                self.default_model = if t.is_empty() || t.eq_ignore_ascii_case("auto") {
                    None
                } else {
                    Some(t.to_string())
                };
            } else {
                anyhow::bail!("default_model must be a string or null");
            }
        }
        if let Some(v) = patch.get("max_inline_response_chars") {
            let n = v
                .as_u64()
                .ok_or_else(|| anyhow::anyhow!("max_inline_response_chars must be an integer >= 256"))?;
            if n < 256 {
                anyhow::bail!("max_inline_response_chars must be >= 256 (got {n})");
            }
            self.max_inline_response_chars = n as usize;
        }
        if let Some(v) = patch.get("launch_stagger_ms").and_then(|x| x.as_array()) {
            if v.len() == 2 {
                if let (Some(lo), Some(hi)) = (v[0].as_u64(), v[1].as_u64()) {
                    self.launch_stagger_ms = (lo, hi);
                }
            }
        }
        if let Some(v) = patch.get("gemini_base_url").and_then(|x| x.as_str()) {
            let trimmed = v.trim();
            if !is_http_url(trimmed) {
                anyhow::bail!("gemini_base_url must be a valid http(s) URL");
            }
            self.gemini_base_url = trimmed.to_string();
        }
        if let Some(drive) = patch.get("drive").and_then(|x| x.as_object()) {
            if let Some(v) = drive.get("enabled").and_then(|x| x.as_bool()) {
                self.drive.enabled = v;
            }
            if let Some(v) = drive.get("gdrive_bin").and_then(|x| x.as_str()) {
                self.drive.gdrive_bin = v.trim().to_string();
            }
            if let Some(v) = drive.get("proxy") {
                if v.is_null() {
                    self.drive.proxy = None;
                } else if let Some(s) = v.as_str() {
                    let s = s.trim();
                    if s.is_empty() {
                        self.drive.proxy = None;
                    } else if is_proxy_url(s) {
                        self.drive.proxy = Some(s.to_string());
                    } else {
                        anyhow::bail!("drive.proxy must be a valid http(s)/socks5(h) proxy URL");
                    }
                } else {
                    anyhow::bail!("drive.proxy must be a string or null");
                }
            }
            if let Some(v) = drive.get("folder_id") {
                if v.is_null() {
                    self.drive.folder_id = None;
                } else if let Some(s) = v.as_str() {
                    let s = s.trim();
                    self.drive.folder_id = if s.is_empty() {
                        None
                    } else {
                        Some(s.to_string())
                    };
                }
            }
            if let Some(v) = drive.get("folder_name").and_then(|x| x.as_str()) {
                if !v.trim().is_empty() {
                    self.drive.folder_name = v.trim().to_string();
                }
            }
            if let Some(v) = drive.get("auto_threshold_chars").and_then(|x| x.as_u64()) {
                self.drive.auto_threshold_chars = v as usize;
            }
            if let Some(v) = drive.get("default_export_format").and_then(|x| x.as_str()) {
                if !v.trim().is_empty() {
                    self.drive.default_export_format = v.trim().to_string();
                }
            }
            if let Some(v) = drive.get("poll_interval_secs").and_then(|x| x.as_u64()) {
                self.drive.poll_interval_secs = v;
            }
            if let Some(v) = drive.get("poll_max_attempts").and_then(|x| x.as_u64()) {
                self.drive.poll_max_attempts = v as u32;
            }
        }
        if let Some(sel) = patch.get("selectors") {
            let overrides: SelectorOverrides = serde_json::from_value(sel.clone())
                .context("invalid selectors override object")?;
            self.selectors = overrides;
        }
        self.sanitize();
        Ok(())
    }
}

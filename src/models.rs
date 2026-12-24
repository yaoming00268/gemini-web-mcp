use crate::config::{HumanizeMode, TypingPreset};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Gemini Web task/tool mode requested by the agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TaskMode {
    Default,
    Fast,
    Flash,
    Thinking,
    Pro,
    #[default]
    Task,
    Agent,
    DeepResearch,
    Canvas,
    Custom(String),
}

impl TaskMode {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().replace(['-', ' '], "_").as_str() {
            "default" | "auto" | "" => Self::Default,
            "fast" | "quick" => Self::Fast,
            "flash" => Self::Flash,
            "thinking" | "reasoning" | "think" => Self::Thinking,
            "pro" => Self::Pro,
            "task" | "task_mode" | "任务" | "任务模式" => Self::Task,
            "agent" | "agent_mode" | "智能体" => Self::Agent,
            "deep_research" | "research" | "深度研究" => Self::DeepResearch,
            "canvas" | "画布" => Self::Canvas,
            other => Self::Custom(other.to_string()),
        }
    }

    pub fn as_key(&self) -> String {
        match self {
            Self::Default => "default".into(),
            Self::Fast => "fast".into(),
            Self::Flash => "flash".into(),
            Self::Thinking => "thinking".into(),
            Self::Pro => "pro".into(),
            Self::Task => "task".into(),
            Self::Agent => "agent".into(),
            Self::DeepResearch => "deep_research".into(),
            Self::Canvas => "canvas".into(),
            Self::Custom(s) => s.clone(),
        }
    }

    pub fn display_zh(&self) -> &str {
        match self {
            Self::Default => "默认模式",
            Self::Fast => "极速模式",
            Self::Flash => "Flash",
            Self::Thinking => "深度思考",
            Self::Pro => "Pro",
            Self::Task => "任务模式",
            Self::Agent => "Agent 模式",
            Self::DeepResearch => "Deep Research",
            Self::Canvas => "Canvas 画布",
            Self::Custom(s) => s.as_str(),
        }
    }

    /// Candidate UI labels searched inside Gemini Web (zh-CN + en-US).
    pub fn candidate_labels(&self) -> Vec<String> {
        match self {
            Self::Default => vec![],
            Self::Fast => vec!["Fast", "Quick", "快速", "极速", "2.5 Flash"]
                .into_iter()
                .map(String::from)
                .collect(),
            Self::Flash => vec!["Flash", "2.5 Flash", "快速"]
                .into_iter()
                .map(String::from)
                .collect(),
            Self::Thinking => vec!["Thinking", "深度思考", "思考", "Reasoning"]
                .into_iter()
                .map(String::from)
                .collect(),
            Self::Pro => vec!["Pro", "2.5 Pro", "3 Pro", "高级"]
                .into_iter()
                .map(String::from)
                .collect(),
            Self::Task => vec![
                "任务",
                "任务模式",
                "Task",
                "Tasks",
                "Task mode",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            Self::Agent => vec![
                "Agent",
                "Agent mode",
                "Agent 模式",
                "智能体",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            Self::DeepResearch => vec!["Deep Research", "深度研究", "研究"]
                .into_iter()
                .map(String::from)
                .collect(),
            Self::Canvas => vec!["Canvas", "画布"].into_iter().map(String::from).collect(),
            Self::Custom(s) => vec![s.clone()],
        }
    }
}

/// Map a requested Gemini Web model alias (e.g. `neon`, `helium`, `pro`, `flash`)
/// to candidate UI labels shown in the composer model selector dropdown.
pub fn model_candidate_labels(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    match trimmed.to_ascii_lowercase().replace(['-', ' '], "_").as_str() {
        "auto" | "default" => Vec::new(),
        "neon" | "氖" | "frontend" | "ui" => vec!["Neon", "氖"]
            .into_iter()
            .map(String::from)
            .collect(),
        "helium" | "氦" | "he" | "backend" => vec!["Helium", "氦"]
            .into_iter()
            .map(String::from)
            .collect(),
        "hydrogen" | "氢" => vec!["Hydrogen", "氢"]
            .into_iter()
            .map(String::from)
            .collect(),
        "carbon" | "碳" => vec!["Carbon", "碳"]
            .into_iter()
            .map(String::from)
            .collect(),
        "pro" => vec!["Pro", "2.5 Pro", "3 Pro", "高级"]
            .into_iter()
            .map(String::from)
            .collect(),
        "flash" | "fast" => vec!["Flash", "快速", "极速"]
            .into_iter()
            .map(String::from)
            .collect(),
        "thinking" | "reasoning" => vec!["Thinking", "深度思考", "思考"]
            .into_iter()
            .map(String::from)
            .collect(),
        _ => vec![trimmed.to_string()],
    }
}

/// Suggest the best Gemini Web model family for a subtask prompt:
/// - `neon`: stronger at frontend, UI, CSS, SVG, layout, visual design
/// - `helium`: stronger at backend, Rust/systems, algorithms, architecture, concurrency
pub fn recommend_model_for_prompt(prompt: &str) -> (&'static str, &'static str) {
    let lower = prompt.to_ascii_lowercase();
    let frontend_cues = [
        "frontend", "front-end", "ui", "ux", "css", "html", "svg", "canvas", "tailwind",
        "react", "vue", "svelte", "egui", "glassmorphic", "glass", "theme", "icon",
        "layout", "animation", "shader", "前端", "界面", "样式", "矢量", "图标", "玻璃",
        "动画", "布局", "交互", "视觉", "美化",
    ];
    let backend_cues = [
        "backend", "back-end", "rust", "cargo", "golang", "python", "sql", "database",
        "api", "grpc", "concurrency", "async", "tokio", "thread", "algorithm", "compiler",
        "kernel", "dsp", "fft", "audio", "protocol", "parser", "后端", "数据库", "算法",
        "架构", "并发", "异步", "解码", "协议", "编译器", "性能", "系统", "单元测试",
    ];
    let fe_score = frontend_cues
        .iter()
        .filter(|c| lower.contains(*c) || prompt.contains(*c))
        .count();
    let be_score = backend_cues
        .iter()
        .filter(|c| lower.contains(*c) || prompt.contains(*c))
        .count();
    if fe_score > be_score {
        ("neon", "frontend/UI/visual strength")
    } else if be_score > fe_score {
        ("helium", "backend/systems/reasoning strength")
    } else {
        ("auto", "general task (keep current model or specify neon/helium)")
    }
}

/// Controls whether large subtask output should be written to Google Drive and collected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DriveOutputMode {
    Off,
    #[default]
    Auto,
    Force,
}

impl DriveOutputMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "false" | "disabled" => Some(Self::Off),
            "auto" => Some(Self::Auto),
            "force" | "on" | "true" | "required" => Some(Self::Force),
            _ => None,
        }
    }
}

/// Full lifecycle state of a parallel Gemini Web conversation slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversationState {
    Queued,
    WaitingDeps,
    Launching,
    SwitchingMode,
    Typing,
    WaitingResponse,
    Collecting,
    Collected,
    KeptActive,
    DeletingRemote,
    Deleted,
    LoginRequired,
    ChallengeRequired,
    RateLimited,
    Crashed,
    Failed,
}

impl ConversationState {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Collected
                | Self::KeptActive
                | Self::Deleted
                | Self::LoginRequired
                | Self::ChallengeRequired
                | Self::RateLimited
                | Self::Failed
        )
    }

    pub fn occupies_live_slot(&self) -> bool {
        matches!(
            self,
            Self::Launching
                | Self::SwitchingMode
                | Self::Typing
                | Self::WaitingResponse
                | Self::Collecting
                | Self::DeletingRemote
        )
    }
}

/// Delivery mechanism / source type for an attachment sent into Gemini Web's composer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentKind {
    /// Auto-detect from path / drive_url / file extension.
    #[default]
    Auto,
    /// Local file pasted into the composer via ClipboardEvent('paste').
    File,
    /// Local image pasted into the composer via ClipboardEvent('paste').
    Image,
    /// Google Drive / Docs file ID or URL (fetched via WebView2 session and pasted as a File attachment).
    Drive,
    /// Google Drive / Docs URL inserted directly as text link inside the prompt.
    DriveLink,
}

/// An attachment (local file, image, or Google Drive file) attached alongside a prompt.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachmentSpec {
    #[serde(default)]
    pub kind: AttachmentKind,
    #[serde(default)]
    pub path: Option<PathBuf>,
    #[serde(default)]
    pub drive_url: Option<String>,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub mime_type: Option<String>,
}

/// Per-attachment upload/paste status reported honestly after attempting delivery.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachmentResult {
    pub label: String,
    pub method: String,
    pub ok: bool,
    pub size_bytes: usize,
    #[serde(default)]
    pub error: Option<String>,
}

/// A single agent-defined subtask dispatched to a Gemini Web conversation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubtaskSpec {
    pub subtask_id: Option<String>,
    pub parent_task_id: Option<String>,
    pub title: Option<String>,
    pub prompt: String,
    #[serde(default)]
    pub task_mode: Option<String>,
    /// Optional Gemini Web model selector (e.g. `neon`, `helium`, `hydrogen`, `carbon`, `pro`, `flash`, `thinking`, or custom label).
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub keep_context: Option<bool>,
    #[serde(default)]
    pub auto_delete_on_collect: Option<bool>,
    #[serde(default)]
    pub humanize_mode: Option<HumanizeMode>,
    #[serde(default)]
    pub typing_preset: Option<TypingPreset>,
    #[serde(default)]
    pub drive_output: Option<DriveOutputMode>,
    #[serde(default)]
    pub drive_folder_id: Option<String>,
    #[serde(default)]
    pub expected_output_format: Option<String>,
    #[serde(default)]
    pub attachments: Vec<AttachmentSpec>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    #[serde(default)]
    pub inject_upstream_outputs: bool,
    #[serde(default)]
    pub wait: bool,
    #[serde(default)]
    pub wait_timeout_secs: Option<u64>,
}

/// One turn inside a conversation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationTurn {
    pub turn_index: usize,
    pub raw_prompt: String,
    pub sent_prompt: String,
    pub response_text: String,
    pub mode_applied: bool,
    pub mode_note: Option<String>,
    #[serde(default)]
    pub model_applied: Option<bool>,
    #[serde(default)]
    pub model_note: Option<String>,
    pub typing_duration_ms: u64,
    pub typo_corrections: usize,
    pub ime_chunks: usize,
    #[serde(default)]
    pub attachment_results: Vec<AttachmentResult>,
    #[serde(default)]
    pub detected_drive_urls: Vec<String>,
    #[serde(default)]
    pub artifact_path: Option<PathBuf>,
    pub timestamp: DateTime<Utc>,
}

/// Durable Google Drive reference for a large output artifact.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriveArtifactRef {
    pub file_id: String,
    pub name: String,
    pub mime_type: String,
    pub web_url: Option<String>,
    pub local_path: PathBuf,
    pub export_format: Option<String>,
    pub size_bytes: u64,
    pub sha256: String,
    pub collected_at: DateTime<Utc>,
}

/// Telemetry summary of the most recent human-like input plan for vector plotting.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TypingTelemetry {
    pub total_chars: usize,
    pub estimated_duration_ms: u64,
    pub actual_duration_ms: u64,
    pub key_events: usize,
    pub ime_chunks: usize,
    pub pause_count: usize,
    pub typo_corrections: usize,
    /// Sampled inter-keystroke delays (ms) for SVG waveform visualization.
    pub delay_samples_ms: Vec<u64>,
    /// Sampled cubic Bézier pointer trajectory points in normalized [0..1, 0..1].
    pub pointer_path: Vec<(f64, f64)>,
}

/// Record for a single parallel Gemini Web conversation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationRecord {
    pub conv_id: String,
    pub subtask_id: String,
    pub parent_task_id: String,
    pub title: String,
    pub state: ConversationState,
    pub task_mode: TaskMode,
    #[serde(default)]
    pub model: Option<String>,
    pub humanize_mode: HumanizeMode,
    pub typing_preset: TypingPreset,
    pub drive_output: DriveOutputMode,
    pub drive_folder_id: Option<String>,
    pub drive_artifact_tag: Option<String>,
    pub expected_output_format: Option<String>,
    pub depends_on: Vec<String>,
    pub inject_upstream_outputs: bool,
    pub priority: i32,
    pub timeout_secs: u64,

    /// Exact live Gemini Web conversation URL (e.g., https://gemini.google.com/app/<id>).
    pub gemini_url: String,
    pub remote_chat_id: Option<String>,

    /// Explicit agent-controlled context retention policy.
    /// `true` => retain conversation so agent can continue via `send_followup`.
    pub keep_context: bool,
    /// If `keep_context == false`, delete remote conversation promptly after durable local harvest.
    pub auto_delete_on_collect: bool,
    pub deleted_remote: bool,
    pub delete_error: Option<String>,

    pub raw_prompt: String,
    pub sent_prompt: String,
    #[serde(default)]
    pub attachments: Vec<AttachmentSpec>,
    #[serde(default)]
    pub attachment_results: Vec<AttachmentResult>,
    pub pending_followup: Option<PendingFollowup>,
    pub turns: Vec<ConversationTurn>,
    pub latest_response: String,
    pub artifact_path: Option<PathBuf>,
    pub artifact_sha256: Option<String>,
    pub artifact_bytes: usize,
    pub drive_artifact: Option<DriveArtifactRef>,
    #[serde(default)]
    pub detected_drive_urls: Vec<String>,
    pub mode_applied: Option<bool>,
    pub mode_note: Option<String>,
    #[serde(default)]
    pub model_applied: Option<bool>,
    #[serde(default)]
    pub model_note: Option<String>,
    pub typing_telemetry: Option<TypingTelemetry>,
    pub crash_count: u32,
    pub retry_count: u32,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingFollowup {
    pub raw_prompt: String,
    pub humanize_mode: HumanizeMode,
    pub typing_preset: TypingPreset,
    pub drive_output: DriveOutputMode,
    pub drive_folder_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub attachments: Vec<AttachmentSpec>,
}

/// Structured event entry displayed in the vector Console GUI log drawer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventEntry {
    pub id: u64,
    pub timestamp: DateTime<Utc>,
    pub level: String,
    pub source: String,
    pub conv_id: Option<String>,
    pub message: String,
}

/// Diagnostic snapshot returned by DOM selector probe.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DomProbeResult {
    pub url: String,
    pub title: String,
    pub logged_in: bool,
    pub login_wall: bool,
    pub challenge_wall: bool,
    pub rate_limited: bool,
    pub input_found: bool,
    pub send_found: bool,
    pub stop_found: bool,
    pub mode_button_found: bool,
    pub response_count: usize,
    pub latest_response_len: usize,
    pub sidebar_chat_found: bool,
    pub detected_remote_id: Option<String>,
    pub matched_selectors: serde_json::Value,
    pub diagnostic_note: Option<String>,
}

/// Local daemon discovery record written to `<data_dir>/daemon.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonInfo {
    pub pid: u32,
    pub host: String,
    pub port: u16,
    pub token: String,
    pub started_at: DateTime<Utc>,
    pub driver_kind: String,
}

/// Compact conversation metadata returned by default from list/health endpoints
/// to avoid blowing up agent context windows with prompts, turns, and telemetry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationSummary {
    pub conv_id: String,
    pub subtask_id: String,
    pub parent_task_id: String,
    pub title: String,
    pub state: ConversationState,
    pub task_mode: TaskMode,
    #[serde(default)]
    pub model: Option<String>,
    pub depends_on: Vec<String>,
    pub gemini_url: String,
    pub remote_chat_id: Option<String>,
    pub keep_context: bool,
    pub auto_delete_on_collect: bool,
    pub deleted_remote: bool,
    pub delete_error: Option<String>,
    pub turn_count: usize,
    pub response_chars: usize,
    pub artifact_path: Option<PathBuf>,
    pub artifact_sha256: Option<String>,
    pub artifact_bytes: usize,
    pub drive_artifact: Option<DriveArtifactRef>,
    #[serde(default)]
    pub detected_drive_urls: Vec<String>,
    pub mode_applied: Option<bool>,
    pub mode_note: Option<String>,
    #[serde(default)]
    pub model_applied: Option<bool>,
    #[serde(default)]
    pub model_note: Option<String>,
    pub crash_count: u32,
    pub retry_count: u32,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

impl From<&ConversationRecord> for ConversationSummary {
    fn from(r: &ConversationRecord) -> Self {
        Self {
            conv_id: r.conv_id.clone(),
            subtask_id: r.subtask_id.clone(),
            parent_task_id: r.parent_task_id.clone(),
            title: r.title.clone(),
            state: r.state,
            task_mode: r.task_mode.clone(),
            model: r.model.clone(),
            depends_on: r.depends_on.clone(),
            gemini_url: r.gemini_url.clone(),
            remote_chat_id: r.remote_chat_id.clone(),
            keep_context: r.keep_context,
            auto_delete_on_collect: r.auto_delete_on_collect,
            deleted_remote: r.deleted_remote,
            delete_error: r.delete_error.clone(),
            turn_count: r.turns.len(),
            response_chars: r.latest_response.chars().count(),
            artifact_path: r.artifact_path.clone(),
            artifact_sha256: r.artifact_sha256.clone(),
            artifact_bytes: r.artifact_bytes,
            drive_artifact: r.drive_artifact.clone(),
            detected_drive_urls: r.detected_drive_urls.clone(),
            mode_applied: r.mode_applied,
            mode_note: r.mode_note.clone(),
            model_applied: r.model_applied,
            model_note: r.model_note.clone(),
            crash_count: r.crash_count,
            retry_count: r.retry_count,
            error: r.error.clone(),
            created_at: r.created_at,
            updated_at: r.updated_at,
            completed_at: r.completed_at,
        }
    }
}

/// Snapshot returned to Console GUI and full health requests (`?full=true`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DashboardSnapshot {
    pub daemon_running: bool,
    pub driver_kind: String,
    pub bridge_url: String,
    pub logged_in: bool,
    pub login_status_note: String,
    pub active_conv_id: Option<String>,
    pub live_slots_used: usize,
    pub max_concurrency: usize,
    pub total_conversations: usize,
    pub kept_conversations: usize,
    pub deleted_conversations: usize,
    pub failed_conversations: usize,
    pub queued_conversations: usize,
    pub drive_available: bool,
    pub drive_cli_installed: bool,
    pub drive_cli_authenticated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drive_auth_note: Option<String>,
    pub webview2_drive_fallback: bool,
    pub drive_version: Option<String>,
    pub open_tabs: usize,
    pub visible_tabs: usize,
    pub hidden_tabs: usize,
    pub last_probe: Option<DomProbeResult>,
    pub conversations: Vec<ConversationRecord>,
    pub events: Vec<EventEntry>,
    pub config: crate::config::AppConfig,
}

/// Standardized machine-readable fallback signal so upstream orchestrators can
/// degrade gracefully to local execution when Google imposes auth/challenge walls.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FallbackSignal {
    pub fallback_recommended: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
    pub retryable: bool,
    #[serde(default)]
    pub affected_conv_ids: Vec<String>,
}

/// Compact health payload returned by default from `GET /api/health` and `gemini_health`.
/// Heavy collections are omitted unless explicitly requested via query parameters or `full=true`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthSummary {
    pub daemon_running: bool,
    pub driver_kind: String,
    pub bridge_url: String,
    pub logged_in: bool,
    pub login_status_note: String,
    pub active_conv_id: Option<String>,
    pub live_slots_used: usize,
    pub max_concurrency: usize,
    pub total_conversations: usize,
    pub kept_conversations: usize,
    pub deleted_conversations: usize,
    pub failed_conversations: usize,
    pub queued_conversations: usize,
    pub challenge_required_conversations: usize,
    pub login_required_conversations: usize,
    pub rate_limited_conversations: usize,
    pub active_challenge_count: usize,
    pub active_login_count: usize,
    pub active_rate_limited_count: usize,
    pub historical_challenge_count: usize,
    pub historical_login_count: usize,
    pub historical_rate_limited_count: usize,
    pub fallback: FallbackSignal,
    pub drive_available: bool,
    pub drive_cli_installed: bool,
    pub drive_cli_authenticated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drive_auth_note: Option<String>,
    pub webview2_drive_fallback: bool,
    pub drive_version: Option<String>,
    pub open_tabs: usize,
    pub visible_tabs: usize,
    pub hidden_tabs: usize,
    pub last_probe: Option<DomProbeResult>,
    pub events_total: usize,
    pub conversations_omitted: bool,
    pub events_omitted: bool,
    pub config_omitted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversations: Option<Vec<ConversationSummary>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub events: Option<Vec<EventEntry>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config: Option<crate::config::AppConfig>,
}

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
            "default" | "auto" | "chat" | "chat_mode" | "normal" | "standard" | "对话" | "对话模式" | "聊天" | "" => Self::Default,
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

/// Map a requested Gemini Web model alias (e.g. `neon`, `helium`, `highest`, `pro`, `flash`)
/// to candidate UI labels ordered with higher-tier variants first.
pub fn model_candidate_labels(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    match trimmed.to_ascii_lowercase().replace(['-', ' '], "_").as_str() {
        "auto" | "default" | "keep" => Vec::new(),
        "neon" | "neon_high" | "氖" | "氖高" | "frontend" | "ui" => vec![
            "Neon High",
            "Neon 高",
            "氖 高",
            "氖高",
            "Neon Pro",
            "Neon",
            "氖",
        ]
        .into_iter()
        .map(String::from)
        .collect(),
        "neon_xhigh" | "氖超高" => vec![
            "Neon XHigh",
            "Neon 超高",
            "氖 超高",
            "Neon High",
            "Neon 高",
            "氖 高",
            "Neon",
            "氖",
        ]
        .into_iter()
        .map(String::from)
        .collect(),
        "helium" | "helium_high" | "氦" | "氦高" | "he" | "backend" => vec![
            "Helium High",
            "Helium 高",
            "氦 高",
            "氦高",
            "Helium Pro",
            "Helium",
            "氦",
        ]
        .into_iter()
        .map(String::from)
        .collect(),
        "helium_xhigh" | "氦超高" => vec![
            "Helium XHigh",
            "Helium 超高",
            "氦 超高",
            "Helium High",
            "Helium 高",
            "氦 高",
            "Helium",
            "氦",
        ]
        .into_iter()
        .map(String::from)
        .collect(),
        "highest" | "best" | "max" | "high" | "ultra" | "pro_high" => vec![
            "Ultra",
            "Pro High",
            "Helium High",
            "Helium 高",
            "氦 高",
            "Neon High",
            "Neon 高",
            "氖 高",
            "3 Pro",
            "2.5 Pro",
            "Pro",
            "Thinking",
            "深度思考",
            "氦",
            "氖",
            "Helium",
            "Neon",
        ]
        .into_iter()
        .map(String::from)
        .collect(),
        "hydrogen" | "氢" => vec!["Hydrogen High", "Hydrogen 高", "氢 高", "Hydrogen", "氢"]
            .into_iter()
            .map(String::from)
            .collect(),
        "carbon" | "碳" => vec!["Carbon High", "Carbon 高", "碳 高", "Carbon", "碳"]
            .into_iter()
            .map(String::from)
            .collect(),
        "pro" => vec!["3 Pro", "2.5 Pro", "Pro High", "Pro", "高级", "氦 高", "氖 高"]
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

/// Suggest the best high-tier Gemini Web model family for a subtask prompt:
/// - `neon`: stronger at frontend, UI, CSS, SVG, layout, visual design (prefers Neon High / 氖 高)
/// - `helium`: stronger at backend, Rust/systems, algorithms, architecture, concurrency (prefers Helium High / 氦 高)
/// - `highest`: high-tier default for general/mixed tasks since Gemini Web quota is abundant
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
        ("neon", "frontend/UI/visual strength (prefers Neon High / 氖 高)")
    } else if be_score > fe_score {
        ("helium", "backend/systems/reasoning strength (prefers Helium High / 氦 高)")
    } else {
        ("highest", "high-tier default (prefers Helium High / Neon High / Pro; quota is abundant)")
    }
}

/// Resolve the effective model selector to switch to on Gemini Web.
/// - Explicit `"auto"` / `"default"` / `"keep"` disables switching.
/// - `"auto_high"` routes to `neon` (frontend), `helium` (backend), or `highest` (general).
pub fn resolve_effective_model(
    requested: Option<&str>,
    default_model: Option<&str>,
    prompt: &str,
) -> Option<String> {
    let raw = requested
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| default_model.map(str::trim).filter(|s| !s.is_empty()))?;
    match raw.to_ascii_lowercase().replace(['-', ' '], "_").as_str() {
        "auto" | "default" | "keep" => None,
        "auto_high" => Some(recommend_model_for_prompt(prompt).0.to_string()),
        _ => Some(raw.to_string()),
    }
}

/// Normalize a list of Gemini Web skill names (trim, strip leading `@`, deduplicate).
pub fn normalize_skill_names(raw: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for item in raw {
        let s = item.trim().trim_start_matches('@').trim();
        if s.is_empty() {
            continue;
        }
        if !out.iter().any(|existing: &String| existing.eq_ignore_ascii_case(s)) {
            out.push(s.to_string());
        }
    }
    out
}

fn default_true_model() -> bool {
    true
}

/// Result of attempting to invoke a Gemini Web skill via `@skill_name` inside the composer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillInvokeResult {
    pub skill: String,
    pub applied: bool,
    pub method: String,
    #[serde(default)]
    pub matched_label: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

/// Entry scraped from `https://gemini.google.com/customize/skills`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeminiWebSkill {
    pub name: String,
    pub description: String,
    pub installed: bool,
    pub section: String,
    #[serde(default)]
    pub url: Option<String>,
}

/// Request to create (manually or by upload) a Gemini Web skill via the Customize Skills editor.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateSkillRequest {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub instructions: Option<String>,
    #[serde(default)]
    pub upload_path: Option<PathBuf>,
    #[serde(default)]
    pub editor_url: Option<String>,
    #[serde(default = "default_true_model")]
    pub save: bool,
}

/// Outcome of creating a Gemini Web skill.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateSkillResult {
    pub ok: bool,
    pub applied: bool,
    pub saved: bool,
    pub verified_in_list: bool,
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub editor_fields_found: Vec<String>,
    #[serde(default)]
    pub available_buttons: Vec<String>,
    pub diagnostic_note: String,
}

/// Entry scraped from Gemini Web Customize -> Connected Apps (`关联应用`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeminiWebMcpApp {
    pub name: String,
    pub description: String,
    pub connected: bool,
    pub is_custom: bool,
    #[serde(default)]
    pub server_url: Option<String>,
    pub section: String,
}

/// Request to add a custom remote HTTPS MCP server inside Gemini Web Connected Apps.
/// Secret fields (`client_secret`, `bearer_token`) are never logged or echoed back.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddWebMcpRequest {
    pub server_url: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub auth_type: Option<String>,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub client_secret: Option<String>,
    #[serde(default)]
    pub bearer_token: Option<String>,
    #[serde(default)]
    pub apps_url: Option<String>,
    #[serde(default = "default_true_model")]
    pub open_for_oauth: bool,
}

/// Outcome of attempting to add a custom MCP server on Gemini Web.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddWebMcpResult {
    pub ok: bool,
    pub applied: bool,
    pub oauth_required: bool,
    pub url: String,
    #[serde(default)]
    pub matched_fields: Vec<String>,
    #[serde(default)]
    pub available_buttons: Vec<String>,
    pub diagnostic_note: String,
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

/// Controls how upstream DAG dependency outputs are propagated to downstream subtasks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UpstreamMode {
    /// Inline a bounded text excerpt of upstream responses into the downstream prompt.
    #[default]
    Summary,
    /// Attach each upstream dependency's saved artifact file as a File attachment.
    AttachArtifact,
    /// Inject upstream Google Drive links (or concise local artifact references).
    DriveLink,
}

impl UpstreamMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "summary" | "inline" | "text" => Some(Self::Summary),
            "attach_artifact" | "artifact" | "attach" => Some(Self::AttachArtifact),
            "drive_link" | "drive" | "link" => Some(Self::DriveLink),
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
    Cancelled,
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
                | Self::Crashed
                | Self::Cancelled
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
    /// Optional Gemini Web model selector (e.g. `auto_high`, `neon`, `helium`, `highest`, `hydrogen`, `carbon`, `pro`, `flash`, `thinking`, or custom label).
    #[serde(default)]
    pub model: Option<String>,
    /// Optional Gemini Web skill names invoked via `@skill_name` before the prompt text.
    #[serde(default)]
    pub skills: Vec<String>,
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
    /// Optional local directories automatically packed into Markdown context attachments via `pack_dir_to_markdown`.
    #[serde(default)]
    pub attach_dirs: Vec<PathBuf>,
    /// If true (default), fail the subtask before submitting if any requested attachment fails to attach.
    #[serde(default)]
    pub strict_attachments: Option<bool>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    #[serde(default)]
    pub inject_upstream_outputs: bool,
    /// How upstream dependency outputs are passed when `inject_upstream_outputs` is true (or `upstream_mode` is set).
    #[serde(default)]
    pub upstream_mode: UpstreamMode,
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
    pub skill_results: Vec<SkillInvokeResult>,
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
    #[serde(default)]
    pub skills: Vec<String>,
    pub humanize_mode: HumanizeMode,
    pub typing_preset: TypingPreset,
    pub drive_output: DriveOutputMode,
    pub drive_folder_id: Option<String>,
    pub drive_artifact_tag: Option<String>,
    pub expected_output_format: Option<String>,
    pub depends_on: Vec<String>,
    pub inject_upstream_outputs: bool,
    #[serde(default)]
    pub upstream_mode: UpstreamMode,
    #[serde(default)]
    pub strict_attachments: bool,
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
    #[serde(default)]
    pub skill_results: Vec<SkillInvokeResult>,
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
    pub skills: Vec<String>,
    #[serde(default)]
    pub attachments: Vec<AttachmentSpec>,
    #[serde(default)]
    pub strict_attachments: bool,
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
    #[serde(default)]
    pub skills: Vec<String>,
    pub depends_on: Vec<String>,
    pub gemini_url: String,
    pub remote_chat_id: Option<String>,
    pub keep_context: bool,
    pub auto_delete_on_collect: bool,
    pub deleted_remote: bool,
    pub delete_error: Option<String>,
    pub turn_count: usize,
    pub response_chars: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_preview: Option<String>,
    pub artifact_path: Option<PathBuf>,
    pub artifact_sha256: Option<String>,
    pub artifact_bytes: usize,
    pub drive_artifact: Option<DriveArtifactRef>,
    #[serde(default)]
    pub detected_drive_urls: Vec<String>,
    #[serde(default)]
    pub attachment_results: Vec<AttachmentResult>,
    pub mode_applied: Option<bool>,
    pub mode_note: Option<String>,
    #[serde(default)]
    pub model_applied: Option<bool>,
    #[serde(default)]
    pub model_note: Option<String>,
    #[serde(default)]
    pub skill_results: Vec<SkillInvokeResult>,
    pub crash_count: u32,
    pub retry_count: u32,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

impl From<&ConversationRecord> for ConversationSummary {
    fn from(r: &ConversationRecord) -> Self {
        let trimmed = r.latest_response.trim();
        let response_preview = if trimmed.is_empty() {
            None
        } else {
            let mut preview: String = trimmed.chars().take(240).collect();
            if trimmed.chars().count() > 240 {
                preview.push_str("...");
            }
            Some(preview)
        };
        Self {
            conv_id: r.conv_id.clone(),
            subtask_id: r.subtask_id.clone(),
            parent_task_id: r.parent_task_id.clone(),
            title: r.title.clone(),
            state: r.state,
            task_mode: r.task_mode.clone(),
            model: r.model.clone(),
            skills: r.skills.clone(),
            depends_on: r.depends_on.clone(),
            gemini_url: r.gemini_url.clone(),
            remote_chat_id: r.remote_chat_id.clone(),
            keep_context: r.keep_context,
            auto_delete_on_collect: r.auto_delete_on_collect,
            deleted_remote: r.deleted_remote,
            delete_error: r.delete_error.clone(),
            turn_count: r.turns.len(),
            response_chars: r.latest_response.chars().count(),
            response_preview,
            artifact_path: r.artifact_path.clone(),
            artifact_sha256: r.artifact_sha256.clone(),
            artifact_bytes: r.artifact_bytes,
            drive_artifact: r.drive_artifact.clone(),
            detected_drive_urls: r.detected_drive_urls.clone(),
            attachment_results: r.attachment_results.clone(),
            mode_applied: r.mode_applied,
            mode_note: r.mode_note.clone(),
            model_applied: r.model_applied,
            model_note: r.model_note.clone(),
            skill_results: r.skill_results.clone(),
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
    pub max_concurrency_cap: usize,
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
    pub max_concurrency_cap: usize,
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

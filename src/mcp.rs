use crate::bridge_http::{connect_or_autostart, urlencoding_encode, BridgeClient};
use crate::config::{AppConfig, HumanizeMode, TypingPreset};
use crate::drive::{ensure_artifact_subdir, DriveCollector};
use crate::humanizer::humanize_prompt;
use crate::models::DriveOutputMode;
use crate::typing::build_typing_plan;
use anyhow::Result;
use parking_lot::{Mutex, RwLock};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

const PROTOCOL_VERSION: &str = "2025-06-18";
const MAX_STDIO_WORKERS: usize = 32;

fn annot(read_only: bool, destructive: bool, idempotent: bool, open_world: bool) -> Value {
    json!({
        "readOnlyHint": read_only,
        "destructiveHint": destructive,
        "idempotentHint": idempotent,
        "openWorldHint": open_world
    })
}

pub fn tool_definitions() -> Value {
    let mut tools = Vec::new();
    tools.push(json!({
        "name": "gemini_health",
        "description": "Check Gemini Web MCP daemon status, embedded WebView2 login state, concurrency slot usage, conversation counts, fallback signal (challenge/login/rate-limit), latest DOM probe, and Google Drive availability. Auto-starts the hidden background daemon by default when called via MCP (pass autostart=false for a passive check). Returns a compact summary by default; pass include_conversations, events_limit, include_config, or full=true for expanded details.",
        "annotations": annot(true, false, true, false),
        "inputSchema": {
            "type": "object",
            "properties": {
                "autostart": { "type": "boolean", "default": true, "description": "Automatically launch the hidden background daemon if it is not running (ignored when --no-autostart is set)." },
                "include_conversations": { "type": "boolean", "default": false, "description": "Include compact ConversationSummary entries." },
                "events_limit": { "type": "integer", "minimum": 0, "maximum": 400, "default": 0, "description": "Include the most recent N event entries (0 omits events)." },
                "include_config": { "type": "boolean", "default": false, "description": "Include runtime AppConfig in the response." },
                "full": { "type": "boolean", "default": false, "description": "Return the full legacy DashboardSnapshot including all conversation turns and telemetry." }
            },
            "additionalProperties": false
        }
    }));
    tools.push(json!({
        "name": "gemini_list_modes",
        "description": "List supported Gemini Web task/tool modes, model options, humanization levels, and typing cadence presets.",
        "annotations": annot(true, false, true, false),
        "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
    }));
    tools.push(json!({
        "name": "gemini_preview_humanize",
        "description": "Dry-run preview of prompt humanization, model recommendation, missing-attachment warning, optional Google Drive export instruction, and human-like typing schedule telemetry (no browser interaction).",
        "annotations": annot(true, false, true, false),
        "inputSchema": {
            "type": "object",
            "properties": {
                "prompt": { "type": "string", "description": "Subtask prompt drafted by the agent." },
                "humanize_mode": { "type": "string", "enum": ["none", "light", "natural"] },
                "typing_preset": { "type": "string", "enum": ["paste", "natural", "careful", "brisk", "stealth"] },
                "drive_output": { "type": "string", "enum": ["off", "auto", "force"] },
                "subtask_id": { "type": "string" },
                "drive_folder_id": { "type": "string" },
                "expected_output_format": { "type": "string" },
                "attachments": {
                    "type": "array",
                    "description": "Optional attachments list (used to check whether source-file attachment warning applies).",
                    "items": { "type": "object" }
                },
                "attach_dirs": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional directory paths to auto-pack as context attachments."
                }
            },
            "required": ["prompt"]
        }
    }));
    tools.push(json!({
        "name": "gemini_submit_subtask",
        "description": "Dispatch one agent-authored subtask to a new parallel Gemini Web conversation. Defaults to fast clipboard paste ('paste') with a short review pause (optional char-by-char presets: natural/careful/brisk/stealth). Prefer drive_output='force' or 'auto' for code/project deliverables so Task mode writes complete files to Google Drive and replies only with Drive links + a short summary. Always pass attachments or attach_dirs for code/repo tasks. Returns a compact ConversationSummary (with attachment_results and response_preview) by default (pass include_details=true for full record).",
        "annotations": annot(false, false, false, true),
        "inputSchema": {
            "type": "object",
            "properties": {
                "prompt": { "type": "string" },
                "title": { "type": "string" },
                "parent_task_id": { "type": "string" },
                "subtask_id": { "type": "string" },
                "task_mode": { "type": "string", "description": "default | fast | flash | thinking | pro | task | agent | deep_research | canvas (task = composer 对话/任务 toggle, distinct from sidebar agent)" },
                "model": { "type": "string", "description": "Gemini Web high-tier model selector (default config is auto_high): auto_high | highest | neon (Neon High/Neon 高/氖 高, frontend/UI/CSS/SVG) | helium (Helium High/Helium 高/氦 高, backend/Rust/systems/algorithms) | neon_xhigh | helium_xhigh | hydrogen | carbon | pro | flash | thinking | auto (keep current) | or exact UI label." },
                "skills": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional Gemini Web skill names to invoke via @skill_name before pasting the prompt (e.g. [\"clean-coder\", \"技巧\"])."
                },
                "keep_context": { "type": "boolean", "description": "Agent decides whether to keep remote chat context for follow-ups." },
                "auto_delete_on_collect": { "type": "boolean" },
                "humanize_mode": { "type": "string", "enum": ["none", "light", "natural"] },
                "typing_preset": { "type": "string", "enum": ["paste", "natural", "careful", "brisk", "stealth"] },
                "drive_output": { "type": "string", "enum": ["off", "auto", "force"] },
                "drive_folder_id": { "type": "string" },
                "expected_output_format": { "type": "string" },
                "include_details": { "type": "boolean", "default": false },
                "attachments": {
                    "type": "array",
                    "description": "Files, images, or Google Drive files to paste/attach into the Gemini Web composer.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "kind": { "type": "string", "enum": ["auto", "file", "image", "drive", "drive_link"] },
                            "path": { "type": "string", "description": "Local file or image path pasted via ClipboardEvent('paste')." },
                            "drive_url": { "type": "string", "description": "Google Drive/Docs URL or file ID (fetched via WebView2 and pasted, or linked)." },
                            "filename": { "type": "string" },
                            "mime_type": { "type": "string" }
                        }
                    }
                },
                "attach_dirs": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Local directories automatically packed into Markdown context attachments via pack_dir_to_markdown (eliminates manual cli pack hop)."
                },
                "strict_attachments": {
                    "type": "boolean",
                    "default": true,
                    "description": "Fail the subtask before submitting if any attachment fails to upload/paste (default: true; pass false for best-effort)."
                },
                "depends_on": { "type": "array", "items": { "type": "string" } },
                "inject_upstream_outputs": { "type": "boolean", "default": false },
                "upstream_mode": {
                    "type": "string",
                    "enum": ["summary", "attach_artifact", "drive_link"],
                    "default": "summary",
                    "description": "How upstream dependency outputs are passed: inline summary excerpt, attached local artifact file, or Google Drive link."
                },
                "priority": { "type": "integer" },
                "timeout_secs": { "type": "integer", "minimum": 15 },
                "wait": { "type": "boolean", "default": false },
                "wait_timeout_secs": { "type": "integer", "minimum": 1 }
            },
            "required": ["prompt"]
        }
    }));
    tools.push(json!({
        "name": "gemini_batch_dispatch",
        "description": "Dispatch multiple agent-split subtasks in parallel with optional depends_on DAG ordering (scoped per parent_task_id) and upstream propagation (summary | attach_artifact | drive_link).",
        "annotations": annot(false, false, false, true),
        "inputSchema": {
            "type": "object",
            "properties": {
                "parent_task_id": { "type": "string" },
                "wait_all": { "type": "boolean", "default": false },
                "wait_timeout_secs": { "type": "integer", "minimum": 1 },
                "include_details": { "type": "boolean", "default": false },
                "subtasks": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "subtask_id": { "type": "string" },
                            "title": { "type": "string" },
                            "prompt": { "type": "string" },
                            "task_mode": { "type": "string" },
                            "model": { "type": "string", "description": "auto_high | highest | neon (Neon High/UI) | helium (Helium High/backend) | pro | flash | thinking | auto | custom label" },
                            "skills": { "type": "array", "items": { "type": "string" }, "description": "Optional Gemini Web skill names invoked via @skill_name." },
                            "keep_context": { "type": "boolean" },
                            "auto_delete_on_collect": { "type": "boolean" },
                            "humanize_mode": { "type": "string", "enum": ["none", "light", "natural"] },
                            "typing_preset": { "type": "string", "enum": ["paste", "natural", "careful", "brisk", "stealth"] },
                            "drive_output": { "type": "string", "enum": ["off", "auto", "force"] },
                            "drive_folder_id": { "type": "string" },
                            "attachments": {
                                "type": "array",
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "kind": { "type": "string", "enum": ["auto", "file", "image", "drive", "drive_link"] },
                                        "path": { "type": "string" },
                                        "drive_url": { "type": "string" },
                                        "filename": { "type": "string" },
                                        "mime_type": { "type": "string" }
                                    }
                                }
                            },
                            "attach_dirs": { "type": "array", "items": { "type": "string" } },
                            "strict_attachments": { "type": "boolean", "default": true },
                            "depends_on": { "type": "array", "items": { "type": "string" } },
                            "inject_upstream_outputs": { "type": "boolean" },
                            "upstream_mode": { "type": "string", "enum": ["summary", "attach_artifact", "drive_link"], "default": "summary" },
                            "priority": { "type": "integer" },
                            "timeout_secs": { "type": "integer" }
                        },
                        "required": ["prompt"]
                    }
                }
            },
            "required": ["subtasks"]
        }
    }));
    tools.push(json!({
        "name": "gemini_list_conversations",
        "description": "List tracked Gemini Web conversations (newest-updated first) as compact summaries (live URLs, status, keep_context policy, deletion state, turn count, response size/preview, attachment_results, Drive refs, and artifact paths). Defaults to limit=20; pass limit/offset or include_details=true as needed.",
        "annotations": annot(true, false, true, false),
        "inputSchema": {
            "type": "object",
            "properties": {
                "parent_task_id": { "type": "string" },
                "state": { "type": "string" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 20 },
                "offset": { "type": "integer", "minimum": 0, "default": 0 },
                "include_details": { "type": "boolean", "default": false, "description": "Return full ConversationRecord entries including prompts, turns, and typing telemetry." }
            }
        }
    }));
    tools.push(json!({
        "name": "gemini_get_conversation",
        "description": "Fetch details, exact Gemini URL, collected output (supports paging for large responses and caps long prompts unless include_full_output=true), typing telemetry, and Drive artifact metadata for one conversation.",
        "annotations": annot(true, false, true, false),
        "inputSchema": {
            "type": "object",
            "properties": {
                "conv_id": { "type": "string" },
                "include_full_output": { "type": "boolean", "default": false },
                "offset": { "type": "integer", "minimum": 0 },
                "limit": { "type": "integer", "minimum": 1 }
            },
            "required": ["conv_id"]
        }
    }));
    tools.push(json!({
        "name": "gemini_wait_for_conversation",
        "description": "Wait for a conversation (conv_id) or batch (parent_task_id) to reach a terminal state. Returns IMMEDIATELY the instant a task completes (zero wasted tail wait). Coding/analysis Task runs commonly take 3–5 minutes, so default timeout_secs is 240 (server cap configurable up to 600, default 300) — avoid wasteful 55s micro-polls. Emits MCP notifications/progress when progressToken is provided. When next_action='poll_wait' and fallback.fallback_recommended=false, keep waiting instead of rewriting locally.",
        "annotations": annot(true, false, true, false),
        "inputSchema": {
            "type": "object",
            "properties": {
                "conv_id": { "type": "string" },
                "parent_task_id": { "type": "string" },
                "timeout_secs": { "type": "integer", "minimum": 1, "maximum": 600, "default": 240 },
                "include_details": { "type": "boolean", "default": false }
            }
        }
    }));
    tools.push(json!({
        "name": "gemini_send_followup",
        "description": "Continue working inside an existing kept Gemini Web conversation, reusing its context. Returns a compact ConversationSummary by default (pass include_details=true for full record).",
        "annotations": annot(false, false, false, true),
        "inputSchema": {
            "type": "object",
            "properties": {
                "conv_id": { "type": "string" },
                "prompt": { "type": "string" },
                "humanize_mode": { "type": "string", "enum": ["none", "light", "natural"] },
                "keep_context": { "type": "boolean" },
                "drive_output": { "type": "string", "enum": ["off", "auto", "force"] },
                "drive_folder_id": { "type": "string" },
                "model": { "type": "string", "description": "Optional model override for this follow-up (e.g. auto_high, highest, neon, helium)." },
                "skills": { "type": "array", "items": { "type": "string" }, "description": "Optional Gemini Web skill names invoked via @skill_name." },
                "include_details": { "type": "boolean", "default": false },
                "attachments": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "kind": { "type": "string", "enum": ["auto", "file", "image", "drive", "drive_link"] },
                            "path": { "type": "string" },
                            "drive_url": { "type": "string" },
                            "filename": { "type": "string" },
                            "mime_type": { "type": "string" }
                        }
                    }
                },
                "attach_dirs": { "type": "array", "items": { "type": "string" } },
                "strict_attachments": { "type": "boolean", "default": true },
                "wait": { "type": "boolean", "default": false },
                "wait_timeout_secs": { "type": "integer", "minimum": 1 }
            },
            "required": ["conv_id", "prompt"]
        }
    }));
    tools.push(json!({
        "name": "gemini_cancel_conversation",
        "description": "Immediately cancel a queued, waiting, or running conversation, aborting its worker thread and releasing its WebView2 tab slot.",
        "annotations": annot(false, true, true, false),
        "inputSchema": {
            "type": "object",
            "properties": {
                "conv_id": { "type": "string" },
                "include_details": { "type": "boolean", "default": false }
            },
            "required": ["conv_id"]
        }
    }));
    tools.push(json!({
        "name": "gemini_retry_conversation",
        "description": "Re-queue a failed, crashed, cancelled, or wall-paused conversation for execution (optionally resetting to a fresh chat URL or overriding the prompt).",
        "annotations": annot(false, false, false, true),
        "inputSchema": {
            "type": "object",
            "properties": {
                "conv_id": { "type": "string" },
                "reset_remote": { "type": "boolean", "default": false, "description": "Start a brand-new Gemini Web chat URL instead of reusing the prior conversation URL." },
                "prompt": { "type": "string", "description": "Optional revised prompt to replace the original raw_prompt." },
                "wait": { "type": "boolean", "default": false },
                "wait_timeout_secs": { "type": "integer", "minimum": 1 },
                "include_details": { "type": "boolean", "default": false }
            },
            "required": ["conv_id"]
        }
    }));
    tools.push(json!({
        "name": "gemini_collect_result",
        "description": "Force harvest/re-harvest the latest response from an open Gemini Web conversation into durable local artifact storage.",
        "annotations": annot(false, false, true, false),
        "inputSchema": {
            "type": "object",
            "properties": {
                "conv_id": { "type": "string" },
                "include_details": { "type": "boolean", "default": false }
            },
            "required": ["conv_id"]
        }
    }));
    tools.push(json!({
        "name": "gemini_set_context_policy",
        "description": "Explicitly decide whether to keep a conversation's context or allow remote deletion after collection. Returns a compact ConversationSummary by default.",
        "annotations": annot(false, false, true, false),
        "inputSchema": {
            "type": "object",
            "properties": {
                "conv_id": { "type": "string" },
                "keep_context": { "type": "boolean" },
                "auto_delete_on_collect": { "type": "boolean" },
                "include_details": { "type": "boolean", "default": false }
            },
            "required": ["conv_id", "keep_context"]
        }
    }));
    tools.push(json!({
        "name": "gemini_delete_conversation",
        "description": "Delete a conversation on Gemini Web (backs up any un-saved output locally first unless force=true; force=true also aborts active workers) and free its embedded browser tab slot. Returns a compact ConversationSummary by default.",
        "annotations": annot(false, true, true, true),
        "inputSchema": {
            "type": "object",
            "properties": {
                "conv_id": { "type": "string" },
                "force": { "type": "boolean", "default": false },
                "purge_local_record": { "type": "boolean", "default": false },
                "include_details": { "type": "boolean", "default": false }
            },
            "required": ["conv_id"]
        }
    }));
    tools.push(json!({
        "name": "gemini_focus_conversation",
        "description": "Bring the embedded browser viewport to a specific conversation URL (or '__login__' for manual Google sign-in / CAPTCHA handling).",
        "annotations": annot(false, false, true, false),
        "inputSchema": {
            "type": "object",
            "properties": { "conv_id": { "type": "string", "default": "__login__" } }
        }
    }));
    tools.push(json!({
        "name": "gemini_window",
        "description": "Show or hide the embedded desktop console window without stopping background workers (useful to bring up login/CAPTCHA UI when needed).",
        "annotations": annot(false, false, true, false),
        "inputSchema": {
            "type": "object",
            "properties": {
                "visible": { "type": "boolean", "description": "true to show the GUI window, false to hide back to background daemon mode." }
            },
            "required": ["visible"]
        }
    }));
    tools.push(json!({
        "name": "gemini_screenshot",
        "description": "Capture a PNG screenshot of a Gemini Web conversation tab (or '__login__' / active tab) via native WebView2 CapturePreview for visual troubleshooting (CAPTCHA, UI drift, attachments, error states). Returns an MCP image content block plus saved file path.",
        "annotations": annot(true, false, true, false),
        "inputSchema": {
            "type": "object",
            "properties": {
                "conv_id": { "type": "string", "description": "Target conversation ID or '__login__' (defaults to active tab or '__login__')." },
                "save_to_disk": { "type": "boolean", "default": true, "description": "Also save PNG under <data_dir>/artifacts/screenshot_<conv_id>.png." }
            }
        }
    }));
    tools.push(json!({
        "name": "gemini_probe_dom",
        "description": "Inspect the active or specified Gemini Web tab (or any transient https://gemini.google.com/* url like /usage or /customize/skills?skillEditor). Automatically waits for SPA hydration (default up to 12s) and auto-refreshes once if blank. IMPORTANT: If logged_in=false while login_wall=false (e.g. 'Prompt input not found yet'), the page is still loading — NOT signed out. Retry with refresh=true instead of concluding Gemini Web is unavailable.",
        "annotations": annot(true, false, true, true),
        "inputSchema": {
            "type": "object",
            "properties": {
                "conv_id": { "type": "string" },
                "url": { "type": "string", "description": "Optional https://gemini.google.com/* URL to probe in a transient tab." },
                "wait_ready": { "type": "boolean", "default": true, "description": "Wait for SPA hydration until signed-in marker or wall appears." },
                "refresh": { "type": "boolean", "default": false, "description": "Force-reload the tab before probing." },
                "wait_timeout_secs": { "type": "integer", "minimum": 1, "maximum": 30, "default": 12 }
            }
        }
    }));
    tools.push(json!({
        "name": "gemini_list_skills",
        "description": "List Gemini Web Skills from https://gemini.google.com/customize/skills (installed and available sections).",
        "annotations": annot(true, false, true, true),
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "Optional case-insensitive filter against skill name/description." },
                "installed_only": { "type": "boolean", "default": false }
            }
        }
    }));
    tools.push(json!({
        "name": "gemini_create_skill",
        "description": "Create a Gemini Web Skill via https://gemini.google.com/customize/skills?skillEditor (manual editor or file upload). Defaults to save=true and verifies presence in the skill list; pass save=false to leave the pre-filled editor open for manual review.",
        "annotations": annot(false, false, false, true),
        "inputSchema": {
            "type": "object",
            "properties": {
                "name": { "type": "string" },
                "description": { "type": "string" },
                "instructions": { "type": "string" },
                "upload_path": { "type": "string", "description": "Optional local SKILL.md or archive path for the Upload flow." },
                "editor_url": { "type": "string", "description": "Optional https://gemini.google.com/* editor URL override." },
                "save": { "type": "boolean", "default": true }
            },
            "required": ["name"]
        }
    }));
    tools.push(json!({
        "name": "gemini_delete_skill",
        "description": "Delete a Gemini Web Skill by exact name from https://gemini.google.com/customize/skills.",
        "annotations": annot(false, true, true, true),
        "inputSchema": {
            "type": "object",
            "properties": {
                "name": { "type": "string" }
            },
            "required": ["name"]
        }
    }));
    tools.push(json!({
        "name": "gemini_list_web_mcps",
        "description": "List Gemini Web Connected Apps / custom remote MCP servers from Customize -> Connected Apps (关联应用, /customize/connectors).",
        "annotations": annot(true, false, true, true),
        "inputSchema": {
            "type": "object",
            "properties": {
                "apps_url": { "type": "string", "description": "Optional https://gemini.google.com/* Connected Apps URL override." }
            }
        }
    }));
    tools.push(json!({
        "name": "gemini_add_web_mcp",
        "description": "Add a custom remote HTTPS MCP server in Gemini Web Customize -> Connected Apps (关联应用). Secrets (client_secret, bearer_token) are never logged or returned. Opens the browser tab for user OAuth/consent approval when required.",
        "annotations": annot(false, false, false, true),
        "inputSchema": {
            "type": "object",
            "properties": {
                "server_url": { "type": "string", "description": "Public HTTPS MCP server endpoint URL (Streamable HTTP)." },
                "name": { "type": "string" },
                "description": { "type": "string" },
                "auth_type": { "type": "string", "enum": ["none", "oauth", "bearer"] },
                "client_id": { "type": "string" },
                "client_secret": { "type": "string" },
                "bearer_token": { "type": "string" },
                "apps_url": { "type": "string" },
                "open_for_oauth": { "type": "boolean", "default": true }
            },
            "required": ["server_url"]
        }
    }));
    tools.push(json!({
        "name": "gemini_remove_web_mcp",
        "description": "Remove or disconnect a custom MCP app by name from Gemini Web Customize -> Connected Apps.",
        "annotations": annot(false, true, true, true),
        "inputSchema": {
            "type": "object",
            "properties": {
                "name": { "type": "string" },
                "apps_url": { "type": "string" }
            },
            "required": ["name"]
        }
    }));
    tools.push(json!({
        "name": "gemini_drive_list",
        "description": "Read-only search or listing of Google Drive output files using the local gdrive CLI.",
        "annotations": annot(true, false, true, true),
        "inputSchema": {
            "type": "object",
            "properties": {
                "folder_id": { "type": "string" },
                "query": { "type": "string" },
                "max": { "type": "integer", "minimum": 1, "maximum": 200, "default": 25 }
            }
        }
    }));
    tools.push(json!({
        "name": "gemini_drive_collect",
        "description": "Collect a large subtask artifact from Google Drive via WebView2 session cookies or gdrive CLI (by file_id, drive_url, or artifact_tag) and export/download it locally.",
        "annotations": annot(false, false, true, true),
        "inputSchema": {
            "type": "object",
            "properties": {
                "file_id": { "type": "string" },
                "drive_url": { "type": "string" },
                "artifact_tag": { "type": "string" },
                "query": { "type": "string" },
                "folder_id": { "type": "string" },
                "export_format": { "type": "string", "description": "md | txt | html | csv | tsv | pdf | docx" },
                "preview_chars": { "type": "integer", "minimum": 0, "maximum": 12000, "default": 1200 },
                "conv_id": { "type": "string" }
            }
        }
    }));
    let drive_cfg_schema = json!({
        "type": "object",
        "properties": {
            "enabled": { "type": "boolean" },
            "gdrive_bin": { "type": "string" },
            "proxy": { "type": ["string", "null"] },
            "folder_id": { "type": ["string", "null"] },
            "folder_name": { "type": "string" },
            "auto_threshold_chars": { "type": "integer", "minimum": 0 },
            "default_export_format": { "type": "string" },
            "poll_interval_secs": { "type": "integer", "minimum": 1, "maximum": 60 },
            "poll_max_attempts": { "type": "integer", "minimum": 1, "maximum": 60 }
        }
    });
    let selectors_schema = json!({
        "type": "object",
        "properties": {
            "input_box": { "type": "array", "items": { "type": "string" } },
            "send_button": { "type": "array", "items": { "type": "string" } },
            "stop_button": { "type": "array", "items": { "type": "string" } },
            "response_container": { "type": "array", "items": { "type": "string" } },
            "mode_button": { "type": "array", "items": { "type": "string" } },
            "new_chat_button": { "type": "array", "items": { "type": "string" } }
        }
    });
    tools.push(json!({
        "name": "gemini_update_config",
        "description": "Update runtime configuration (max_concurrency 1..12, default_model, default_wait_timeout_secs, max_sync_wait_secs, default_timeout_secs, default_task_mode, default_humanize_mode, typing_preset, base_cpm, typo_prob, drive settings, selector overrides).",
        "annotations": annot(false, false, true, false),
        "inputSchema": {
            "type": "object",
            "properties": {
                "bridge_host": { "type": "string", "description": "Loopback host (127.0.0.1, localhost, ::1)." },
                "max_concurrency": { "type": "integer", "minimum": 1, "maximum": 12 },
                "default_task_mode": { "type": "string" },
                "default_model": { "type": ["string", "null"] },
                "default_humanize_mode": { "type": "string", "enum": ["none", "light", "natural"] },
                "typing_preset": { "type": "string", "enum": ["paste", "natural", "careful", "brisk", "stealth"] },
                "base_cpm": { "type": "integer", "minimum": 60, "maximum": 1200 },
                "typo_prob": { "type": "number", "minimum": 0.0, "maximum": 0.08 },
                "default_keep_context": { "type": "boolean" },
                "default_auto_delete_on_collect": { "type": "boolean" },
                "response_stable_ms": { "type": "integer", "minimum": 800, "maximum": 60000 },
                "default_timeout_secs": { "type": "integer", "minimum": 15, "maximum": 3600 },
                "default_wait_timeout_secs": { "type": "integer", "minimum": 15, "maximum": 600 },
                "max_sync_wait_secs": { "type": "integer", "minimum": 30, "maximum": 600 },
                "auto_start_gui": { "type": "boolean" },
                "render_inactive_tabs": { "type": "boolean" },
                "pause_console_ui_when_hidden": { "type": "boolean" },
                "max_inline_response_chars": { "type": "integer", "minimum": 256, "maximum": 200000 },
                "launch_stagger_ms": { "type": "array", "items": { "type": "integer", "minimum": 0 }, "minItems": 2, "maxItems": 2 },
                "gemini_base_url": { "type": "string" },
                "drive": drive_cfg_schema,
                "selectors": selectors_schema
            },
            "additionalProperties": true
        }
    }));
    Value::Array(tools)
}

fn id_key(id: &Value) -> String {
    serde_json::to_string(id).unwrap_or_else(|_| id.to_string())
}

fn write_json_line<W: Write>(out: &Arc<Mutex<W>>, val: &Value) -> Result<()> {
    let mut g = out.lock();
    writeln!(g, "{val}")?;
    g.flush()?;
    Ok(())
}

fn format_tool_result(name: &str, id: Value, res: Result<Value>) -> Value {
    match res {
        Ok(mut data) => {
            if name == "gemini_screenshot" {
                let b64 = data
                    .get("data")
                    .and_then(|d| d.get("base64"))
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let mime = data
                    .get("data")
                    .and_then(|d| d.get("mime_type"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("image/png")
                    .to_string();
                if let Some(obj) = data.get_mut("data").and_then(|d| d.as_object_mut()) {
                    obj.remove("base64");
                }
                let meta_text = serde_json::to_string(&data).unwrap_or_else(|_| data.to_string());
                let mut content = vec![json!({ "type": "text", "text": meta_text })];
                if let Some(img_b64) = b64 {
                    content.push(json!({
                        "type": "image",
                        "data": img_b64,
                        "mimeType": mime
                    }));
                }
                return json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": content,
                        "structuredContent": data,
                        "isError": false
                    }
                });
            }
            let text = serde_json::to_string(&data).unwrap_or_else(|_| data.to_string());
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "content": [{ "type": "text", "text": text }],
                    "structuredContent": data,
                    "isError": false
                }
            })
        }
        Err(e) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "content": [{ "type": "text", "text": format!("Error: {e}") }],
                "isError": true
            }
        }),
    }
}

/// Run MCP JSON-RPC 2.0 server over stdin/stdout (newline-delimited messages).
/// Handles `tools/call` concurrently on worker threads so long waits never head-of-line block
/// `ping`, `gemini_health`, `gemini_list_conversations`, or `notifications/cancelled`.
pub fn run_stdio_server(cfg: AppConfig, allow_autostart: bool) -> Result<()> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let out: Arc<Mutex<std::io::BufWriter<std::io::Stdout>>> =
        Arc::new(Mutex::new(std::io::BufWriter::new(stdout)));
    let live_cfg = Arc::new(RwLock::new(cfg));
    let in_flight: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let active_workers = Arc::new(AtomicUsize::new(0));
    let mut workers: Vec<std::thread::JoinHandle<()>> = Vec::new();

    for line_res in stdin.lock().lines() {
        let line = match line_res {
            Ok(l) => l,
            Err(_) => break,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                });
                let _ = write_json_line(&out, &err_resp);
                continue;
            }
        };

        let id = req.get("id").cloned();
        let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

        // Notifications have no `id` and expect no reply.
        if id.is_none() {
            if method == "notifications/cancelled" {
                if let Some(req_id) = params.get("requestId") {
                    let key = id_key(req_id);
                    if let Some(flag) = in_flight.lock().get(&key) {
                        flag.store(true, Ordering::SeqCst);
                    }
                }
            }
            continue;
        }
        let id = id.unwrap();

        match method {
            "initialize" => {
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": PROTOCOL_VERSION,
                        "capabilities": { "tools": { "listChanged": false } },
                        "serverInfo": {
                            "name": "gemini-web-mcp",
                            "version": env!("CARGO_PKG_VERSION")
                        },
                        "instructions": "Abundant-quota high-tier delegation strategy: (1) Gemini Web quota is abundant and output tokens cost far more locally, so aggressively delegate substantial code, UI, refactoring, analysis, and doc subtasks to Gemini Web Task mode (task_mode='task', drive_output='force' or 'auto', with attachments or attach_dirs). (2) Default to higher-tier models: default_model='auto_high' picks neon (Neon High/Neon 高/氖 高) for frontend/UI/CSS/SVG, helium (Helium High/Helium 高/氦 高) for backend/Rust/systems/algorithms, and highest (Ultra/Pro High/Helium 高/Neon 高) for general tasks. Default concurrency is 6 (max 12). (3) Wait generously and avoid short micro-polls: coding/analysis Task runs commonly take 3–5 minutes; pass timeout_secs=240..300 to gemini_wait_for_conversation (returns IMMEDIATELY on completion and emits notifications/progress when progressToken is present). Only fall back locally on real errors or fallback_recommended=true. (4) Do NOT mistake cold-start loading for being offline: gemini_probe_dom auto-waits (12s) and auto-refreshes blank tabs. Use gemini_screenshot for visual troubleshooting, gemini_cancel_conversation to abort stuck runs, and gemini_retry_conversation to re-run failed/crashed tasks. (5) Use skills=['name'] to invoke Gemini Web skills via @name, gemini_list_skills/gemini_create_skill/gemini_delete_skill to manage skills, and gemini_list_web_mcps/gemini_add_web_mcp/gemini_remove_web_mcp for custom Web MCP servers."
                    }
                });
                let _ = write_json_line(&out, &resp);
            }
            "ping" => {
                let _ = write_json_line(&out, &json!({ "jsonrpc": "2.0", "id": id, "result": {} }));
            }
            "tools/list" => {
                let _ = write_json_line(
                    &out,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "tools": tool_definitions() }
                    }),
                );
            }
            "resources/list" => {
                let _ = write_json_line(
                    &out,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "resources": [] }
                    }),
                );
            }
            "prompts/list" => {
                let _ = write_json_line(
                    &out,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "prompts": [] }
                    }),
                );
            }
            "tools/call" => {
                // Reap finished worker handles so vector doesn't grow unboundedly.
                workers.retain(|h| !h.is_finished());

                let name = params
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
                let progress_token = params
                    .get("_meta")
                    .and_then(|m| m.get("progressToken"))
                    .cloned();
                let key = id_key(&id);
                let prev_workers = active_workers.fetch_add(1, Ordering::SeqCst);
                if prev_workers >= MAX_STDIO_WORKERS {
                    active_workers.fetch_sub(1, Ordering::SeqCst);
                    let _ = write_json_line(
                        &out,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": {
                                "code": -32001,
                                "message": "MCP stdio concurrency limit reached; retry shortly"
                            }
                        }),
                    );
                    continue;
                }
                let cancel_flag = Arc::new(AtomicBool::new(false));
                in_flight.lock().insert(key.clone(), cancel_flag.clone());

                let out_c = out.clone();
                let cfg_lock = live_cfg.clone();
                let in_flight_c = in_flight.clone();
                let active_c = active_workers.clone();
                let id_for_worker = id.clone();
                let key_for_worker = key.clone();
                let handle = std::thread::Builder::new()
                    .name(format!("gwm-mcp-{name}"))
                    .spawn(move || {
                        struct WorkerGuard(Arc<AtomicUsize>);
                        impl Drop for WorkerGuard {
                            fn drop(&mut self) {
                                self.0.fetch_sub(1, Ordering::SeqCst);
                            }
                        }
                        let _guard = WorkerGuard(active_c);
                        let cfg_snap = refresh_live_config(&cfg_lock);
                        let res = dispatch_tool_call_concurrent(
                            &cfg_snap,
                            allow_autostart,
                            &name,
                            &args,
                            progress_token,
                            &cancel_flag,
                            &out_c,
                        );
                        if name == "gemini_update_config" {
                            if let Ok(ref v) = res {
                                if let Some(new_cfg_val) = v.get("data") {
                                    if let Ok(parsed) =
                                        serde_json::from_value::<AppConfig>(new_cfg_val.clone())
                                    {
                                        *cfg_lock.write() = parsed;
                                    }
                                }
                            }
                        }
                        in_flight_c.lock().remove(&key_for_worker);
                        if cancel_flag.load(Ordering::SeqCst) {
                            let err_resp = json!({
                                "jsonrpc": "2.0",
                                "id": id_for_worker,
                                "error": { "code": -32800, "message": "Request cancelled" }
                            });
                            let _ = write_json_line(&out_c, &err_resp);
                        } else {
                            let resp = format_tool_result(&name, id_for_worker, res);
                            let _ = write_json_line(&out_c, &resp);
                        }
                    });
                match handle {
                    Ok(h) => workers.push(h),
                    Err(e) => {
                        active_workers.fetch_sub(1, Ordering::SeqCst);
                        in_flight.lock().remove(&key);
                        let _ = write_json_line(
                            &out,
                            &json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": {
                                    "code": -32603,
                                    "message": format!("Failed to spawn MCP worker thread: {e}")
                                }
                            }),
                        );
                    }
                }
            }
            other => {
                let _ = write_json_line(
                    &out,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32601, "message": format!("Method not found: {other}") }
                    }),
                );
            }
        }
    }

    // Wait for any in-flight tool calls before closing stdio cleanly (so pipelined batch tests get all replies).
    for h in workers {
        let _ = h.join();
    }
    Ok(())
}

fn refresh_live_config(cfg_lock: &Arc<RwLock<AppConfig>>) -> AppConfig {
    let cur = cfg_lock.read().clone();
    if let Ok(disk_cfg) = AppConfig::load_or_create(Some(cur.data_dir.clone())) {
        *cfg_lock.write() = disk_cfg.clone();
        return disk_cfg;
    }
    cur
}

pub fn dispatch_tool_call(
    cfg: &AppConfig,
    allow_autostart: bool,
    name: &str,
    args: &Value,
) -> Result<Value> {
    // Pure local tools that work even when the GUI daemon is stopped.
    match name {
        "gemini_list_modes" => {
            return Ok(json!({
                "ok": true,
                "task_modes": [
                    { "key": "default", "label": "默认模式" },
                    { "key": "fast", "label": "极速模式" },
                    { "key": "flash", "label": "Flash" },
                    { "key": "thinking", "label": "深度思考" },
                    { "key": "pro", "label": "Pro" },
                    { "key": "task", "label": "任务模式" },
                    { "key": "agent", "label": "Agent 模式" },
                    { "key": "deep_research", "label": "Deep Research" },
                    { "key": "canvas", "label": "Canvas 画布" }
                ],
                "humanize_modes": ["none", "light", "natural"],
                "typing_presets": ["paste", "natural", "careful", "brisk", "stealth"],
                "drive_output_modes": ["off", "auto", "force"],
                "model_options": [
                    { "key": "auto_high", "label": "Auto High（默认推荐：前端→Neon High，后端→Helium High，通用→Highest）" },
                    { "key": "highest", "label": "Highest / 最高阶（Ultra > Pro High > 氦 高 > 氖 高 > Pro）" },
                    { "key": "neon", "label": "Neon High / 氖 高（推荐：前端、UI、CSS、SVG、视觉设计）" },
                    { "key": "neon_xhigh", "label": "Neon XHigh / 氖 超高" },
                    { "key": "helium", "label": "Helium High / 氦 高（推荐：后端、Rust、系统、算法、并发架构）" },
                    { "key": "helium_xhigh", "label": "Helium XHigh / 氦 超高" },
                    { "key": "auto", "label": "保持当前模型（不切换）" },
                    { "key": "hydrogen", "label": "Hydrogen High / 氢 高" },
                    { "key": "carbon", "label": "Carbon High / 碳 高" },
                    { "key": "pro", "label": "Pro（3 Pro / 2.5 Pro / 高级）" },
                    { "key": "flash", "label": "Flash" },
                    { "key": "thinking", "label": "Thinking" }
                ],
                "wait_defaults": {
                    "default_wait_timeout_secs": cfg.default_wait_timeout_secs,
                    "max_sync_wait_secs": cfg.max_sync_wait_secs,
                    "hard_max_sync_wait_secs": crate::config::HARD_MAX_SYNC_WAIT_SECS,
                    "early_return": true,
                    "progress_notifications": true
                },
                "concurrency_defaults": {
                    "max_concurrency": cfg.max_concurrency,
                    "max_concurrency_cap": crate::config::MAX_CONCURRENCY_CAP
                },
                "delegation_policy": "Gemini Web quota is abundant — aggressively delegate coding/UI/analysis subtasks with high-tier models (auto_high/neon/helium/highest), default concurrency 6 (cap 12), and 240–300s waits (instant early return on completion). Invoke skills with skills=['name'] (@name) and manage them via gemini_list_skills / gemini_create_skill / gemini_delete_skill."
            }));
        }
        "gemini_preview_humanize" => {
            let prompt = args
                .get("prompt")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("prompt is required"))?;
            let hmode = match args.get("humanize_mode") {
                None | Some(Value::Null) => cfg.default_humanize_mode,
                Some(Value::String(s)) => HumanizeMode::parse(s)
                    .ok_or_else(|| anyhow::anyhow!("invalid humanize_mode: {s}"))?,
                Some(other) => {
                    anyhow::bail!("invalid humanize_mode: expected string, got {other}")
                }
            };
            let preset = match args.get("typing_preset") {
                None | Some(Value::Null) => cfg.typing_profile.preset,
                Some(Value::String(s)) => TypingPreset::parse(s)
                    .ok_or_else(|| anyhow::anyhow!("invalid typing_preset: {s}"))?,
                Some(other) => {
                    anyhow::bail!("invalid typing_preset: expected string, got {other}")
                }
            };
            let dmode = match args.get("drive_output") {
                None | Some(Value::Null) => DriveOutputMode::Auto,
                Some(Value::String(s)) => DriveOutputMode::parse(s)
                    .ok_or_else(|| anyhow::anyhow!("invalid drive_output: {s}"))?,
                Some(other) => {
                    anyhow::bail!("invalid drive_output: expected string, got {other}")
                }
            };
            let tag = args
                .get("subtask_id")
                .and_then(|v| v.as_str())
                .unwrap_or("preview");
            let folder = args.get("drive_folder_id").and_then(|v| v.as_str());
            let fmt = args.get("expected_output_format").and_then(|v| v.as_str());
            let seed = fastrand::u64(..);
            let h = humanize_prompt(prompt, hmode, dmode, &cfg.drive, tag, fmt, folder, seed);
            let plan = build_typing_plan(&h.output, &preset.profile(), seed.wrapping_add(7));
            let has_att = args
                .get("attachments")
                .and_then(|v| v.as_array())
                .is_some_and(|a| !a.is_empty())
                || args
                    .get("attach_dirs")
                    .and_then(|v| v.as_array())
                    .is_some_and(|a| !a.is_empty());
            let warnings: Vec<String> =
                crate::humanizer::detect_missing_attachments_warning(prompt, has_att)
                    .into_iter()
                    .collect();
            let (rec_model, rec_reason) = crate::models::recommend_model_for_prompt(prompt);
            return Ok(json!({
                "ok": true,
                "humanized": h,
                "typing_telemetry": plan.telemetry,
                "step_count": plan.steps.len(),
                "recommended_model": rec_model,
                "recommended_model_reason": rec_reason,
                "warnings": warnings
            }));
        }
        "gemini_drive_list" => {
            if let Some(client) = BridgeClient::from_env_or_discovery(&cfg.data_dir) {
                if client.get("/api/health").is_ok() {
                    return client.post("/api/drive/list", args);
                }
            }
            let collector = DriveCollector::new(cfg.drive.clone());
            let folder = args.get("folder_id").and_then(|v| v.as_str());
            let query_s = args.get("query").and_then(|v| v.as_str());
            let max = args.get("max").and_then(|v| v.as_u64()).unwrap_or(25) as usize;
            let items = if let Some(q) = query_s.filter(|s| !s.trim().is_empty()) {
                collector.search_by_name(q, folder)?
            } else {
                collector.list_folder(folder, max)?
            };
            return Ok(json!({ "ok": true, "data": items }));
        }
        "gemini_drive_collect" if args.get("conv_id").and_then(|v| v.as_str()).is_none() => {
            if let Some(client) = BridgeClient::from_env_or_discovery(&cfg.data_dir) {
                if client.get("/api/health").is_ok() {
                    return client.post("/api/drive/collect", args);
                }
            }
            let has_explicit_ref = args
                .get("file_id")
                .or_else(|| args.get("drive_url"))
                .and_then(|v| v.as_str())
                .is_some_and(|s| !s.trim().is_empty());
            if allow_autostart && has_explicit_ref {
                if let Ok(client) = connect_or_autostart(cfg, true) {
                    return client.post("/api/drive/collect", args);
                }
            }
            let collector = DriveCollector::new(cfg.drive.clone());
            let file_ref = args
                .get("file_id")
                .or_else(|| args.get("drive_url"))
                .and_then(|v| v.as_str());
            let tag = args
                .get("artifact_tag")
                .or_else(|| args.get("query"))
                .and_then(|v| v.as_str());
            let folder = args.get("folder_id").and_then(|v| v.as_str());
            let fmt = args.get("export_format").and_then(|v| v.as_str());
            let out_dir = ensure_artifact_subdir(&cfg.data_dir);
            let dref = collector.resolve_and_collect(file_ref, tag, folder, &out_dir, fmt)?;
            let preview_chars = args
                .get("preview_chars")
                .and_then(|v| v.as_u64())
                .map(|n| n.min(12_000) as usize)
                .unwrap_or(1_200);
            let mut resp = json!({ "ok": true, "data": dref });
            if preview_chars > 0 {
                resp["preview"] = json!(DriveCollector::read_text_preview(&dref.local_path, preview_chars));
            }
            return Ok(resp);
        }
        "gemini_health" => {
            let autostart = opt_bool_arg(args, "autostart")?.unwrap_or(true);
            let mut q = Vec::new();
            if opt_bool_arg(args, "full")? == Some(true) {
                q.push("full=true".to_string());
            } else {
                if let Some(v) = opt_bool_arg(args, "include_conversations")? {
                    q.push(format!("include_conversations={v}"));
                }
                if let Some(v) = opt_bool_arg(args, "include_config")? {
                    q.push(format!("include_config={v}"));
                }
                if let Some(n) = opt_u64_arg(args, "events_limit")? {
                    if n > 400 {
                        anyhow::bail!("invalid events_limit: {n} (expected 0..=400)");
                    }
                    q.push(format!("events_limit={n}"));
                }
            }
            let path = if q.is_empty() {
                "/api/health".to_string()
            } else {
                format!("/api/health?{}", q.join("&"))
            };
            if let Some(client) = BridgeClient::from_env_or_discovery(&cfg.data_dir) {
                if let Ok(v) = client.get(&path) {
                    return Ok(v.get("data").cloned().unwrap_or(v));
                }
            }
            if allow_autostart && autostart {
                if let Ok(client) = connect_or_autostart(cfg, true) {
                    if let Ok(v) = client.get(&path) {
                        return Ok(v.get("data").cloned().unwrap_or(v));
                    }
                }
            }
            let drive_status = DriveCollector::new(cfg.drive.clone()).probe_status();
            let drive_auth_note = if !drive_status.authenticated {
                let base = drive_status
                    .auth_note
                    .as_deref()
                    .unwrap_or("gdrive CLI not authenticated");
                Some(format!(
                    "{base}. Explicit Drive/Docs URLs returned in replies still auto-collect via the logged-in WebView2 session without gdrive auth login; run `gdrive auth login` (or set GCLI_ACCESS_TOKEN) only for gemini_drive_list / tag-based search."
                ))
            } else {
                drive_status.auth_note
            };
            return Ok(json!({
                "daemon_running": false,
                "message": "GUI daemon is not running yet. Pass autostart=true (default in MCP) or launch `gemini-web-mcp daemon` / `gui`.",
                "drive_available": drive_status.installed && drive_status.authenticated,
                "drive_cli_installed": drive_status.installed,
                "drive_cli_authenticated": drive_status.authenticated,
                "drive_auth_note": drive_auth_note,
                "webview2_drive_fallback": true,
                "drive_version": drive_status.version,
                "data_dir": cfg.data_dir
            }));
        }
        _ => {}
    }

    let client = connect_or_autostart(cfg, allow_autostart)?;
    match name {
        "gemini_submit_subtask" => client.post("/api/subtasks", args),
        "gemini_batch_dispatch" => client.post("/api/batch", args),
        "gemini_list_conversations" => {
            let mut q = Vec::new();
            if let Some(p) = args.get("parent_task_id").and_then(|v| v.as_str()) {
                q.push(format!("parent_task_id={}", urlencoding_encode(p)));
            }
            if let Some(s) = args.get("state").and_then(|v| v.as_str()) {
                q.push(format!("state={}", urlencoding_encode(s)));
            }
            if let Some(d) = opt_bool_arg(args, "include_details")? {
                q.push(format!("include_details={d}"));
            }
            if let Some(n) = opt_u64_arg(args, "limit")? {
                if !(1..=200).contains(&n) {
                    anyhow::bail!("invalid limit: {n} (expected 1..=200)");
                }
                q.push(format!("limit={n}"));
            }
            if let Some(o) = opt_u64_arg(args, "offset")? {
                q.push(format!("offset={o}"));
            }
            let path = if q.is_empty() {
                "/api/conversations".to_string()
            } else {
                format!("/api/conversations?{}", q.join("&"))
            };
            client.get(&path)
        }
        "gemini_get_conversation" => {
            let cid = args
                .get("conv_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("conv_id is required"))?;
            let mut resp = client.get(&format!("/api/conversations/{}", urlencoding_encode(cid)))?;
            let include_full = args
                .get("include_full_output")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let offset = args.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let limit = args
                .get("limit")
                .and_then(|v| v.as_u64())
                .map(|x| x as usize)
                .unwrap_or(cfg.max_inline_response_chars);

            if !include_full {
                if let Some(data) = resp.get_mut("data").and_then(|v| v.as_object_mut()) {
                    if let Some(text) = data.get("latest_response").and_then(|v| v.as_str()) {
                        let total_chars = text.chars().count();
                        if total_chars > limit || offset > 0 {
                            let end = (offset + limit).min(total_chars);
                            let slice: String = if offset < total_chars {
                                let start_byte = text
                                    .char_indices()
                                    .nth(offset)
                                    .map(|(i, _)| i)
                                    .unwrap_or(text.len());
                                let end_byte = if end >= total_chars {
                                    text.len()
                                } else {
                                    text.char_indices()
                                        .nth(end)
                                        .map(|(i, _)| i)
                                        .unwrap_or(text.len())
                                };
                                text[start_byte..end_byte].to_string()
                            } else {
                                String::new()
                            };
                            data.insert("latest_response".into(), Value::String(slice));
                            data.insert("response_truncated".into(), Value::Bool(end < total_chars));
                            data.insert("total_response_chars".into(), json!(total_chars));
                            data.insert("offset".into(), json!(offset));
                            data.insert("returned_chars".into(), json!(end.saturating_sub(offset)));
                        }
                    }
                    // Also cap long raw_prompt / sent_prompt and historical turn bodies so huge prompts
                    // or multi-turn transcripts do not blow up agent context windows.
                    let prompt_cap = limit.min(2000);
                    let mut prompt_truncated = false;
                    for field in ["raw_prompt", "sent_prompt"] {
                        if let Some(p) = data.get(field).and_then(|v| v.as_str()) {
                            if p.chars().count() > prompt_cap {
                                let short: String = p.chars().take(prompt_cap).collect();
                                data.insert(
                                    field.into(),
                                    Value::String(format!(
                                        "{short}... [truncated; pass include_full_output=true]"
                                    )),
                                );
                                prompt_truncated = true;
                            }
                        }
                    }
                    if prompt_truncated {
                        data.insert("prompt_truncated".into(), Value::Bool(true));
                    }
                    if let Some(turns) = data.get_mut("turns").and_then(|v| v.as_array_mut()) {
                        let turn_cap = limit.min(1000);
                        let turn_prompt_cap = limit.min(500);
                        for t in turns.iter_mut() {
                            if let Some(rt) = t.get("response_text").and_then(|v| v.as_str()) {
                                if rt.chars().count() > turn_cap {
                                    let short: String = rt.chars().take(turn_cap).collect();
                                    t["response_text"] = Value::String(format!("{short}... [truncated; pass include_full_output=true]"));
                                }
                            }
                            for pf in ["raw_prompt", "sent_prompt"] {
                                if let Some(pt) = t.get(pf).and_then(|v| v.as_str()) {
                                    if pt.chars().count() > turn_prompt_cap {
                                        let short: String = pt.chars().take(turn_prompt_cap).collect();
                                        t[pf] = Value::String(format!("{short}... [truncated]"));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Ok(resp)
        }
        "gemini_wait_for_conversation" => client.post("/api/wait", args),
        "gemini_send_followup" => client.post("/api/followup", args),
        "gemini_cancel_conversation" => client.post("/api/cancel", args),
        "gemini_retry_conversation" => client.post("/api/retry", args),
        "gemini_collect_result" => client.post("/api/collect", args),
        "gemini_set_context_policy" => client.post("/api/policy", args),
        "gemini_delete_conversation" => client.post("/api/delete", args),
        "gemini_focus_conversation" => client.post("/api/focus", args),
        "gemini_window" => client.post("/api/window", args),
        "gemini_screenshot" => client.post("/api/screenshot", args),
        "gemini_probe_dom" => client.post("/api/probe", args),
        "gemini_list_skills" => client.post("/api/skills/list", args),
        "gemini_create_skill" => client.post("/api/skills/create", args),
        "gemini_delete_skill" => client.post("/api/skills/delete", args),
        "gemini_list_web_mcps" => client.post("/api/web-mcp/list", args),
        "gemini_add_web_mcp" => client.post("/api/web-mcp/add", args),
        "gemini_remove_web_mcp" => client.post("/api/web-mcp/remove", args),
        "gemini_drive_list" => client.post("/api/drive/list", args),
        "gemini_drive_collect" => client.post("/api/drive/collect", args),
        "gemini_update_config" => client.post("/api/config", args),
        other => Err(anyhow::anyhow!("unknown tool: {other}")),
    }
}

/// Slice long waits (`gemini_wait_for_conversation`, and `submit`/`batch`/`followup`/`retry` when
/// `wait`/`wait_all` is true) into bounded chunks when the MCP client supplies `_meta.progressToken`,
/// emitting `notifications/progress` heartbeats and honoring `notifications/cancelled`.
pub fn dispatch_tool_call_with_progress<W: Write>(
    cfg: &AppConfig,
    allow_autostart: bool,
    name: &str,
    args: &Value,
    progress_token: Option<Value>,
    out: &mut W,
) -> Result<Value> {
    let cancel = AtomicBool::new(false);
    let mut emit = |notif: &Value| {
        let _ = writeln!(out, "{notif}");
        let _ = out.flush();
    };
    dispatch_tool_call_with_hooks(cfg, allow_autostart, name, args, progress_token, &cancel, &mut emit)
}

fn dispatch_tool_call_concurrent<W: Write>(
    cfg: &AppConfig,
    allow_autostart: bool,
    name: &str,
    args: &Value,
    progress_token: Option<Value>,
    cancel: &AtomicBool,
    out: &Arc<Mutex<W>>,
) -> Result<Value> {
    let mut emit = |notif: &Value| {
        let _ = write_json_line(out, notif);
    };
    dispatch_tool_call_with_hooks(cfg, allow_autostart, name, args, progress_token, cancel, &mut emit)
}

fn dispatch_tool_call_with_hooks<F: FnMut(&Value)>(
    cfg: &AppConfig,
    allow_autostart: bool,
    name: &str,
    args: &Value,
    progress_token: Option<Value>,
    cancel: &AtomicBool,
    emit_notif: &mut F,
) -> Result<Value> {
    // Always slice blocking wait operations so `notifications/cancelled` is honored promptly
    // even when the MCP client did not supply `_meta.progressToken`.
    let is_blocking_wait = match name {
        "gemini_wait_for_conversation" => true,
        "gemini_submit_subtask" | "gemini_send_followup" | "gemini_retry_conversation" => {
            args.get("wait").and_then(|v| v.as_bool()).unwrap_or(false)
        }
        "gemini_batch_dispatch" => args
            .get("wait_all")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        _ => false,
    };

    if !is_blocking_wait {
        return dispatch_tool_call(cfg, allow_autostart, name, args);
    }

    let client = connect_or_autostart(cfg, allow_autostart)?;
    let include_details = args
        .get("include_details")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    // For submit/batch/followup/retry with wait=true, dispatch non-blocking first, then run sliced wait.
    let (wait_target, extra_warnings, extra_parent_id, requested) = match name {
        "gemini_wait_for_conversation" => (
            args.clone(),
            None,
            None,
            args.get("timeout_secs")
                .and_then(|v| v.as_u64())
                .unwrap_or(cfg.default_wait_timeout_secs),
        ),
        "gemini_batch_dispatch" => {
            let mut dispatch_args = args.clone();
            if let Some(obj) = dispatch_args.as_object_mut() {
                obj.insert("wait_all".into(), json!(false));
            }
            let dispatched = client.post("/api/batch", &dispatch_args)?;
            let pid = dispatched
                .get("parent_task_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let warnings = dispatched.get("warnings").cloned();
            let req = args
                .get("wait_timeout_secs")
                .and_then(|v| v.as_u64())
                .unwrap_or(cfg.default_wait_timeout_secs);
            (
                json!({ "parent_task_id": pid, "include_details": include_details }),
                warnings,
                Some(pid),
                req,
            )
        }
        other => {
            let endpoint = match other {
                "gemini_submit_subtask" => "/api/subtasks",
                "gemini_send_followup" => "/api/followup",
                "gemini_retry_conversation" => "/api/retry",
                _ => unreachable!(),
            };
            let mut dispatch_args = args.clone();
            if let Some(obj) = dispatch_args.as_object_mut() {
                obj.insert("wait".into(), json!(false));
            }
            let dispatched = client.post(endpoint, &dispatch_args)?;
            let cid = dispatched
                .get("data")
                .and_then(|d| d.get("conv_id"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let warnings = dispatched.get("warnings").cloned();
            let req = args
                .get("wait_timeout_secs")
                .and_then(|v| v.as_u64())
                .unwrap_or(cfg.default_wait_timeout_secs);
            (
                json!({ "conv_id": cid, "include_details": include_details }),
                warnings,
                None,
                req,
            )
        }
    };

    let wait_cap = cfg
        .max_sync_wait_secs
        .clamp(30, crate::config::HARD_MAX_SYNC_WAIT_SECS);
    let target_secs = requested.clamp(1, wait_cap);
    let start = std::time::Instant::now();
    // 4s slices keep `notifications/cancelled` latency <= 4s even without progressToken,
    // while throttling progress notifications to every ~12s to avoid spamming the client.
    const SLICE_SECS: u64 = 4;
    let mut last_progress_emit_secs: f64 = -12.0;

    loop {
        if cancel.load(Ordering::SeqCst) {
            anyhow::bail!("request cancelled");
        }
        let elapsed_secs = start.elapsed().as_secs_f64();
        let remaining_secs = (target_secs as f64 - elapsed_secs).ceil().max(1.0) as u64;
        let slice = remaining_secs.min(SLICE_SECS);
        let mut slice_args = wait_target.clone();
        if let Some(obj) = slice_args.as_object_mut() {
            obj.insert("timeout_secs".into(), json!(slice));
        }
        let mut resp = client.post("/api/wait", &slice_args)?;
        let total_elapsed = start.elapsed().as_secs_f64();
        let done = resp.get("completed").and_then(|v| v.as_bool()).unwrap_or(false)
            || resp
                .get("fallback")
                .and_then(|f| f.get("fallback_recommended"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
        if done || total_elapsed >= target_secs as f64 || cancel.load(Ordering::SeqCst) {
            if let Some(obj) = resp.as_object_mut() {
                let rounded = (total_elapsed * 10.0).round() / 10.0;
                obj.insert("requested_timeout_secs".into(), json!(requested));
                obj.insert("timeout_cap_secs".into(), json!(target_secs));
                obj.insert("wait_capped".into(), json!(requested > wait_cap));
                obj.insert("waited_secs".into(), json!(rounded));
                obj.insert(
                    "waited_timeout_secs".into(),
                    json!(total_elapsed.round().min(target_secs as f64) as u64),
                );
                if let Some(w) = extra_warnings {
                    obj.insert("warnings".into(), w);
                }
                if let Some(pid) = extra_parent_id {
                    obj.insert("parent_task_id".into(), json!(pid));
                }
            }
            return Ok(resp);
        }
        if let Some(ref token) = progress_token {
            if total_elapsed - last_progress_emit_secs >= 12.0 {
                last_progress_emit_secs = total_elapsed;
                let progress_num = total_elapsed.round().min(target_secs as f64) as u64;
                let live = resp
                    .get("progress")
                    .and_then(|p| p.get("live"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let notif = json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/progress",
                    "params": {
                        "progressToken": token,
                        "progress": progress_num,
                        "total": target_secs,
                        "message": format!("Gemini Web working ({progress_num}s/{target_secs}s, live={live})")
                    }
                });
                emit_notif(&notif);
            }
        }
    }
}

fn opt_bool_arg(args: &Value, field: &str) -> Result<Option<bool>> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(other) => anyhow::bail!("invalid {field}: expected boolean, got {other}"),
    }
}

fn opt_u64_arg(args: &Value, field: &str) -> Result<Option<u64>> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_u64()
            .map(Some)
            .ok_or_else(|| anyhow::anyhow!("invalid {field}: expected non-negative integer, got {n}")),
        Some(other) => anyhow::bail!("invalid {field}: expected non-negative integer, got {other}"),
    }
}

---
name: gemini-web-worker
description: >-
  Dispatch agent-split subtasks in parallel to Gemini Web task mode through the
  local Rust + embedded WebView2 MCP bridge (gemini-web-mcp), using human-like
  typing cadence, explicit agent-controlled context retention vs anti-crash
  remote chat deletion, and Google Drive artifact collection for large outputs.
---

# Gemini Web Worker Skill (`gemini-web-mcp`)

Use this skill when delegating agent-split subtasks to Gemini Web (`https://gemini.google.com/app`) via the local `gemini-web-mcp` MCP server or CLI.

## Core Operating Rules

1. **Abundant quota — aggressively delegate & split subtasks.** Gemini Web quota is abundant and output tokens cost far more locally — proactively offload substantial coding, UI design, refactoring, analysis, and long-doc subtasks to Gemini Web Task mode instead of writing large deliverables locally. Decompose into focused subtasks with clear `subtask_id`, `title`, and `depends_on` DAG edges (scoped per `parent_task_id`). Default concurrency is **6** (cap **12**).
2. **Choose higher-tier model services (`model` parameter; default config: `auto_high`).**
   - **Frontend / UI / CSS / SVG / visual / animation tasks** → `model: "neon"` (prefers `Neon High` / `Neon 高` / `氖 高`).
   - **Backend / Rust / systems / algorithms / concurrency / architecture tasks** → `model: "helium"` (prefers `Helium High` / `Helium 高` / `氦 高`).
   - **General / mixed / complex tasks** → `model: "highest"` (prefers `Ultra` > `Pro High` > `Helium High` / `Helium 高` / `氦 高` > `Neon High` / `Neon 高` / `氖 高` > `3 Pro` > `Pro`).
   - `model: "auto_high"` routes automatically via `gemini_preview_humanize` heuristics; pass `model: "auto"` only when explicitly keeping the browser's existing model.
3. **Wait generously (3–5 min) — instant early return, zero wasted polling.** Coding and deep analysis Task runs commonly take **3–5 minutes**. Pass `timeout_secs: 240`–`300` to `gemini_wait_for_conversation` (server cap configurable up to **600s**, default **300s**); it wakes up via condvar and returns **immediately** the instant the task finishes (emitting MCP `notifications/progress` when `progressToken` is supplied on `wait`, `submit(wait=true)`, `batch(wait_all=true)`, `followup(wait=true)`, and `retry(wait=true)`). MCP stdio handles concurrent calls without head-of-line blocking and honors `notifications/cancelled`. Avoid short 55s micro-polls and do NOT bail out to local rewriting while `next_action: "poll_wait"` and `fallback.fallback_recommended: false`.
4. **Gemini Web Skills (`@skill_name`) & Custom Web MCP.**
   - Pass `skills: ["clean-coder", "技巧"]` on `gemini_submit_subtask`, `gemini_batch_dispatch`, or `gemini_send_followup` to invoke `@skill_name` (non-destructive insertion preserves mention chips).
   - Manage skills via `gemini_list_skills`, `gemini_create_skill` (`https://gemini.google.com/customize/skills?skillEditor` or upload flow), and `gemini_delete_skill`.
   - Manage custom remote HTTPS MCP apps in Customize → Connected Apps (`/customize/connectors`, `关联应用`) via `gemini_list_web_mcps`, `gemini_add_web_mcp` (secrets never logged/echoed; focuses browser for user OAuth/consent), and `gemini_remove_web_mcp`.
   - Inspect any `https://gemini.google.com/*` page (e.g. `/usage`, `/customize/skills?skillEditor`, `/customize/connectors`) with `gemini_probe_dom(url=...)` or capture a PNG with `gemini_screenshot`.
5. **Fast paste input (default) & lightweight hidden WebViews.** Default `typing_preset: "paste"` glides the pointer and submits via atomic `ClipboardEvent('paste')` (~1s). Hidden/background WebView2 tabs pause GPU UI rendering (`put_IsVisible(false)`) and console JSON pushes while keeping JS active (`open_tabs` / `visible_tabs` / `hidden_tabs` reported in `gemini_health`) and traversing Shadow DOM / hidden-tab fallbacks for Stop/Input/Mode detection.
6. **Drive-link-first full deliverable delivery (token economics).** Input tokens are far cheaper than output tokens, and Gemini Web has rendering lag + chat output caps. For code, refactoring, or long specs, set `drive_output: "force"` (or `"auto"`): Gemini Task mode writes the **complete deliverable directly to Google Drive** tagged `GWM-<subtask_id>` and replies in chat only with file name(s), Drive link(s), and a 3–5 line summary. Collect via `gemini_drive_collect` / `cli drive-collect` (explicit Drive/Docs URLs returned in replies auto-collect via the logged-in WebView2 session even when `gdrive` CLI is not authenticated; `gdrive auth login` / `GCLI_ACCESS_TOKEN` is only needed for `gemini_drive_list` and tag-based search). Note: Canvas / Immersive Editor / sibling code cards are also extracted automatically during polling.
7. **Always attach target files or directories for code/repo tasks (10-file limit).** Gemini Web cannot read your local workspace and limits each turn to **10 uploaded files/images** (excess UTF-8 text/code files are auto-bundled into a single Markdown attachment; >10 images/binaries fail fast). Attach source files via `attachments` (`--attach` / `--image` / `--drive-file` / `--drive-link`) or auto-pack directories directly with `attach_dirs: ["src/"]` (`--attach-dir`, eliminating manual `cli pack` hops). `strict_attachments` now defaults to **`true`** so attachment failures fail fast instead of sending a naked prompt (pass `strict_attachments: false` / `--no-strict-attachments` for best-effort). `task_mode: "chat"` (or `"对话"`) normalizes cleanly to `default`. For DAG batches, choose `upstream_mode`: `"summary"` (default inline excerpt), `"attach_artifact"` (attach upstream artifact file), or `"drive_link"` (pass Drive link).
8. **Never mistake cold-start hydration for being signed out.** `gemini_probe_dom` auto-waits up to **12s** and auto-refreshes once if a tab stalls blank (`refresh: true` forces a reload). If a probe returns `logged_in: false` with `login_wall: false` (`"Prompt input not found yet"`), the SPA is still hydrating — retry `gemini_probe_dom(refresh=true)` instead of concluding Gemini Web is unavailable.
9. **Compact responses, failure recovery & visual diagnostics.** `submit`, `batch`, `wait`, `followup`, `collect`, `policy`, `cancel`, `retry`, and `delete` return compact `ConversationSummary` records by default (including `response_preview` and `attachment_results`; pass `include_details: true` for full prompts/turns). `gemini_wait_for_conversation` returns `completed`, `timed_out`, `wait_capped`, `waited_secs`, `progress`, `fallback`, and `next_action` (`done` | `poll_wait` | `fallback_local`). Use `gemini_cancel_conversation` to abort stuck runs, `gemini_retry_conversation` to re-run failed/crashed/cancelled runs, `gemini_screenshot` to visually inspect WebView2 state (returns MCP image), and `gemini_window(visible=true)` to show the browser for login/CAPTCHA.

## MCP Tools (Primary)

- `gemini_health` — check daemon, WebView2 login status, active slots, latest probe, `gdrive` availability (compact summary by default; opt in via `include_conversations`, `events_limit`, `include_config`, or `full: true`)
- `gemini_list_modes` — list supported task modes, model aliases, humanize modes, typing presets, concurrency & wait defaults
- `gemini_preview_humanize` — dry-run prompt humanization + model recommendation + missing-attachment check + typing cadence telemetry
- `gemini_submit_subtask` — dispatch one subtask (`prompt`, `task_mode`: `task` vs `agent`, `model`, `skills`, `attachments`, `attach_dirs`, `strict_attachments`, `upstream_mode`, `keep_context`, `drive_output`, `wait`)
- `gemini_batch_dispatch` — dispatch parallel DAG batch (`parent_task_id`, `subtasks[]` with `depends_on`/`upstream_mode`/`attach_dirs`/`strict_attachments`, `wait_all`)
- `gemini_list_conversations` (compact summaries by default; `include_details: true` for full records) / `gemini_get_conversation` / `gemini_wait_for_conversation`
- `gemini_send_followup` — continue inside a kept conversation (supports `attachments`, `attach_dirs`, `strict_attachments`, `skills`, `model`)
- `gemini_cancel_conversation` — abort a queued, waiting, or running conversation and release its WebView2 tab immediately
- `gemini_retry_conversation` — re-queue a failed/crashed/cancelled/wall-paused conversation (optional `reset_remote`, `prompt`, `wait`)
- `gemini_set_context_policy` / `gemini_collect_result` / `gemini_delete_conversation`
- `gemini_focus_conversation` / `gemini_window` / `gemini_screenshot` / `gemini_probe_dom` (supports optional `url` on `https://gemini.google.com/*`)
- `gemini_list_skills` / `gemini_create_skill` / `gemini_delete_skill`
- `gemini_list_web_mcps` / `gemini_add_web_mcp` / `gemini_remove_web_mcp`
- `gemini_drive_list` / `gemini_drive_collect`
- `gemini_update_config`

## Local CLI Commands (Skill Shell Fallback)

```powershell
# Agent mode (no GUI window required!): MCP/CLI auto-starts the hidden background daemon
gemini-web-mcp.exe daemon

# Optional GUI console (only when user wants to log in, solve CAPTCHA, or inspect; closing hides back to background)
gemini-web-mcp.exe gui
gemini-web-mcp.exe cli show
gemini-web-mcp.exe cli hide
gemini-web-mcp.exe cli shutdown

# Check status & available modes/models
gemini-web-mcp.exe cli status
gemini-web-mcp.exe cli modes

# Dry-run humanizer & typing cadence
gemini-web-mcp.exe cli preview --prompt "整理架构对比" --humanize light --typing natural

# Submit one subtask with pasted local file / auto-packed directory / image / Google Drive file
gemini-web-mcp.exe cli submit --title "看图与读文件" --prompt "总结附件并说明图片内容" --attach notes.md --attach-dir src --strict-attachments --image shot.png --mode task --wait
gemini-web-mcp.exe cli submit --title "引用云盘" --prompt "分析这份云盘文档" --drive-file "https://docs.google.com/document/d/<FILE_ID>/edit" --wait

# Submit subtask keeping context for follow-ups
gemini-web-mcp.exe cli submit --title "主设计" --prompt "先拟定模块边界" --mode task --keep-context --wait
gemini-web-mcp.exe cli send <conv_id> --prompt "再展开错误处理策略" --wait

# Control & visual troubleshooting
gemini-web-mcp.exe cli cancel <conv_id>
gemini-web-mcp.exe cli retry <conv_id> --reset-remote --wait
gemini-web-mcp.exe cli screenshot [conv_id] --out debug.png

# Parallel DAG batch
gemini-web-mcp.exe cli batch --file subtasks.json --wait

# Agent flips retention policy and deletes remote chat
gemini-web-mcp.exe cli policy <conv_id> --keep false
gemini-web-mcp.exe cli delete <conv_id>

# Large output via Google Drive (readonly collection)
gemini-web-mcp.exe cli submit --title "长报告" --prompt "撰写完整方案" --drive force --wait
gemini-web-mcp.exe cli drive-collect --tag GWM-<subtask_id> --format md

# Invoke Gemini Web skills (@name) and manage skills / custom Web MCP
gemini-web-mcp.exe cli submit --prompt "实现核心模块" --mode task --model auto_high --skill clean-coder --wait --timeout 240
gemini-web-mcp.exe cli skills list
gemini-web-mcp.exe cli skills create --name "my-skill" --description "说明" --instructions "..."
gemini-web-mcp.exe cli skills delete "my-skill"
gemini-web-mcp.exe cli web-mcp list
gemini-web-mcp.exe cli web-mcp add --url "https://example.com/mcp" --name "my-mcp"
gemini-web-mcp.exe cli web-mcp remove "my-mcp"
gemini-web-mcp.exe cli probe --url "https://gemini.google.com/customize/connectors"

# Inspect / focus embedded browser tab / diagnose DOM selectors
gemini-web-mcp.exe cli open <conv_id>
gemini-web-mcp.exe cli probe
```

## PowerShell Helper

Use `scripts/gwm.ps1` (in this skill folder) as a thin wrapper that automatically resolves `gemini-web-mcp.exe`.

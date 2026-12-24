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

1. **Proactively delegate & split subtasks.** Input tokens cost far less than output tokens — proactively offload substantial coding, UI design, refactoring, and long-doc subtasks to Gemini Web Task mode instead of writing large deliverables locally. Decompose into focused subtasks with clear `subtask_id`, `title`, and `depends_on` DAG edges.
2. **Choose the right model service (`model` parameter).**
   - **Frontend / UI / CSS / SVG / visual / animation tasks** → `model: "neon"` (Neon / 氖 is notably stronger on frontend & visual design).
   - **Backend / Rust / systems / algorithms / concurrency / architecture tasks** → `model: "helium"` (Helium / 氦 is notably stronger on backend & reasoning).
   - Use `gemini_preview_humanize` or `gemini_list_modes` for automatic `recommended_model` hints; omit or use `"auto"` only for neutral tasks.
3. **Wait patiently — do NOT bail out to local rewriting prematurely.** When `gemini_wait_for_conversation` hits the **55s** cap and returns `next_action: "poll_wait"` with `fallback.fallback_recommended: false`, Gemini Web is actively working with zero error or wall. Keep polling until completion (typically 1–4 polls) and integrate `artifact_path` / `drive_artifact.local_path` locally instead of regenerating full files yourself. Only fall back locally on real errors or `fallback.fallback_recommended: true`.
4. **Fast paste input (default) & lightweight hidden WebViews.** Default `typing_preset: "paste"` glides the pointer and submits via atomic `ClipboardEvent('paste')` (~1s). Hidden/background WebView2 tabs pause GPU UI rendering (`put_IsVisible(false)`) and console JSON pushes while keeping JS active (`open_tabs` / `visible_tabs` / `hidden_tabs` reported in `gemini_health`). Output reading strictly stays on normal visible DOM / Google Drive export.
5. **Drive-link-first full deliverable delivery (token economics).** Input tokens are far cheaper than output tokens, and Gemini Web has rendering lag + chat output caps. For code, refactoring, or long specs, set `drive_output: "force"` (or `"auto"`): Gemini Task mode (using subagents as needed) writes the **complete deliverable directly to Google Drive** tagged `GWM-<subtask_id>` and replies in chat only with file name(s), Drive link(s), and a 3–5 line summary. Collect via `gemini_drive_collect` / `cli drive-collect` (WebView2 fallback automatically cleans Docs PUA markers and honors `md`/`txt`, and downloads non-Docs `/file/d/` artifacts via native WebView2 download).
6. **Always attach target files for code/repo tasks.** Gemini Web cannot read your local workspace; attach source files via `attachments` (`--attach` / `--image` / `--drive-file` / `--drive-link`) or bundle a directory first with `cli pack --dir <DIR> --out context.md`. Follow-ups inside an existing conversation with prior attachments/turns suppress missing-attachment warnings automatically.
7. **Compact responses & safe waits.** `submit`, `batch`, `wait`, `followup`, `collect`, `policy`, and `delete` return compact `ConversationSummary` records by default (`include_details: true` opts into full prompts/turns). `gemini_wait_for_conversation` caps each blocking wait at **55s** and returns `completed`, `timed_out`, `wait_capped`, `waited_secs`, `progress`, `fallback`, and `next_action` (`done` | `poll_wait` | `fallback_local`). `gemini_health` separates active wall counts (last 30m / live probe) from historical wall records and distinguishes `drive_cli_installed`, `drive_cli_authenticated`, and `webview2_drive_fallback`.

## MCP Tools (Primary)

- `gemini_health` — check daemon, WebView2 login status, active slots, latest probe, `gdrive` availability (compact summary by default; opt in via `include_conversations`, `events_limit`, `include_config`, or `full: true`)
- `gemini_preview_humanize` — dry-run prompt humanization + typing cadence schedule
- `gemini_submit_subtask` — dispatch one subtask (`prompt`, `task_mode`: `task` = composer 「对话 | 任务」toggle vs `agent` = sidebar `/agent`, `keep_context`, `drive_output`, `wait`)
- `gemini_batch_dispatch` — dispatch parallel DAG batch (`parent_task_id`, `subtasks[]`, `wait_all`)
- `gemini_list_conversations` (compact summaries by default; `include_details: true` for full records) / `gemini_get_conversation` / `gemini_wait_for_conversation`
- `gemini_send_followup` — continue inside a kept conversation
- `gemini_set_context_policy` / `gemini_collect_result` / `gemini_delete_conversation`
- `gemini_focus_conversation` / `gemini_probe_dom`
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

# Check status
gemini-web-mcp.exe cli status

# Dry-run humanizer & typing cadence
gemini-web-mcp.exe cli preview --prompt "整理架构对比" --humanize light --typing natural

# Submit one subtask with pasted local file / image / Google Drive file (auto-delete after harvest)
gemini-web-mcp.exe cli submit --title "看图与读文件" --prompt "总结附件并说明图片内容" --attach notes.md --image shot.png --mode task --wait
gemini-web-mcp.exe cli submit --title "引用云盘" --prompt "分析这份云盘文档" --drive-file "https://docs.google.com/document/d/<FILE_ID>/edit" --wait

# Submit subtask keeping context for follow-ups
gemini-web-mcp.exe cli submit --title "主设计" --prompt "先拟定模块边界" --mode task --keep-context --wait
gemini-web-mcp.exe cli send <conv_id> --prompt "再展开错误处理策略" --wait

# Parallel DAG batch
gemini-web-mcp.exe cli batch --file subtasks.json --wait

# Agent flips retention policy and deletes remote chat
gemini-web-mcp.exe cli policy <conv_id> --keep false
gemini-web-mcp.exe cli delete <conv_id>

# Large output via Google Drive (readonly collection)
gemini-web-mcp.exe cli submit --title "长报告" --prompt "撰写完整方案" --drive force --wait
gemini-web-mcp.exe cli drive-collect --tag GWM-<subtask_id> --format md

# Inspect / focus embedded browser tab / diagnose DOM selectors
gemini-web-mcp.exe cli open <conv_id>
# Alias: gemini-web-mcp.exe cli focus <conv_id>
gemini-web-mcp.exe cli probe
```

## PowerShell Helper

Use `scripts/gwm.ps1` (in this skill folder) as a thin wrapper that automatically resolves `gemini-web-mcp.exe`.

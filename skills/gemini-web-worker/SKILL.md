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

1. **You split and draft the subtasks.** Never dump vague raw user goals wholesale — decompose into focused subtasks with clear `subtask_id`, `title`, and `depends_on` DAG edges.
2. **You decide whether to keep each conversation's context.**
   - One-shot subtask (default): `keep_context: false` -> results are durably harvested to disk (`sha256` verified) and the remote Gemini chat is deleted promptly to prevent tab/browser bloat and crashes.
   - Multi-turn context needed: `keep_context: true` -> conversation stays alive at its exact `gemini_url`; continue via `gemini_send_followup` / `cli send`. Flip to `keep_context: false` or call `delete` once done.
3. **Human-like input.** Keep `humanize_mode` at `light` (or `natural` for open-ended prose tasks, `none` only when exact template headers are strictly required). Never disable delays on live accounts without reason.
4. **Large outputs -> Google Drive.** Set `drive_output: "force"` (or `"auto"`) for long specs/codebases/reports. Gemini is prompted to save to Drive with tag `GWM-<subtask_id>`; collect via `gemini_drive_collect` / `cli drive-collect` (uses `gdrive readonly`).
5. **Login & CAPTCHA belong to the user.** If status returns `login_required` or `challenge_required`, call `gemini_focus_conversation("__login__")` (or `cli open __login__`) and ask the user to complete sign-in/verification manually in the embedded WebView2 browser.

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

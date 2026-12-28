# gemini-web-mcp

**English** | [简体中文](README.zh-CN.md) | [日本語](README.ja.md) | [한국어](README.ko.md)

A **Rust + pure SVG vector console + embedded Edge WebView2** MCP bridge that lets AI agents dispatch split subtasks in parallel to **Gemini Web Task Mode** (`https://gemini.google.com/app`) with human-like input pacing, agent-controlled context retention / remote chat cleanup, attachments, and Google Drive artifact collection.

> **Platform & risk notice**: Embedded WebView2 currently targets **Windows 10/11 (x64)**. Using a real embedded browser with human-like typing cadence reduces obvious automation fingerprints, but no tool can guarantee zero risk under third-party account policies. You always sign in and solve any verification manually.

## Core Features

1. **Gemini Web Task Mode, Model Routing & Fast Paste Input**
   - `typing.rs`: Defaults to `paste` (`ClipboardEvent('paste')`, ~1s submit) with short cubic Bézier pointer glide; optional `natural` / `fast` / `careful` human-like typing cadence (IME chunks, punctuation/thinking pauses, optional typo+backspace outside code fences) remains available.
   - `humanizer.rs`: `none` / `light` / `natural` prompt softening that preserves code blocks, inline code, and URLs verbatim.
   - High-tier `model` routing (`auto_high` default: `neon` → `Neon High`/`氖 高` for frontend/UI/SVG, `helium` → `Helium High`/`氦 高` for backend/Rust/systems, `highest` for general tasks; `auto` keeps current model) and bilingual mode switching for `task` (`对话 | 任务` toggle, distinct from sidebar `/agent`), `agent`, `deep_research`, `canvas`, `thinking`, `pro`, `flash`, `fast`, and `default`.
   - **Gemini Web Skills (`@skill_name`) & Custom Web MCP**: invoke skills via `skills: [...]` (non-destructive mention chip insertion), manage skills via `gemini_list_skills` / `gemini_create_skill` (`?skillEditor` or upload) / `gemini_delete_skill`, manage custom remote HTTPS MCP servers via `gemini_list_web_mcps` / `gemini_add_web_mcp` (secrets delivered via WebView2 `PostWebMessageAsJson` and never interpolated into JS, logged, or echoed) / `gemini_remove_web_mcp`, and inspect any `https://gemini.google.com/*` page via `gemini_probe_dom(url=...)`.
   - Output reading stays strictly on normal visible DOM (with code-fence restoration) and legitimate Google Drive export, with Shadow DOM (`queryAllDeep`) and hidden-tab fallbacks for Stop/Input/Mode/Model detection.
2. **Parallel DAG Execution & Anti-Crash Cleanup**
   - `depends_on` dependency ordering strictly scoped per `parent_task_id`, with cycle detection, transitive multi-hop failure propagation, selectable `upstream_mode` (`summary` | `attach_artifact` | `drive_link`), and configurable concurrency (`max_concurrency`, default `6`, range `1–12`) with staggered launch jitter.
   - **Durable harvest before deletion**: outputs are saved locally with SHA-256 verification before any remote chat is deleted.
   - **Agent decides retention per conversation**: `keep_context: false` (default) deletes the remote chat promptly after harvest to prevent browser bloat; `keep_context: true` keeps the live `gemini_url` open for multi-turn `gemini_send_followup`. Flip anytime with `gemini_set_context_policy` / `gemini_delete_conversation`, abort stuck runs with `gemini_cancel_conversation`, or re-run failed/crashed/cancelled runs with `gemini_retry_conversation`.
3. **Embedded Edge WebView2 Browser (Headless-by-Default Daemon)**
   - No Playwright, Selenium, `--enable-automation`, or headless Chrome.
   - Shared persistent WebView2 profile for manual Google sign-in, 2FA/CAPTCHA handling, and inspecting any conversation link.
   - Agents operate through the silent background daemon (`daemon`) without opening a GUI window; the vector console (`gui` / `cli show`) is strictly on-demand, and clicking `X` hides it back to the background.
4. **Pure SVG Vector Console GUI**
   - Zero external CDN or bitmap dependencies: interactive task DAG, concurrency & harvest ring gauges, typing-interval waveform & Bézier cursor plot, live conversation pool cards, humanizer dry-run sandbox, Google Drive collector panel, and settings/MCP snippet generator.
5. **Attachments, Google Drive & Compact Context APIs**
   - Send local files (`--attach`), auto-packed directories (`attach_dirs` / `--attach-dir`), images (`--image`), Drive files fetched via WebView2 (`--drive-file`), or pasted Drive links (`--drive-link`), with optional `strict_attachments` (`--strict-attachments`) to fail fast if any attachment does not attach. Injection tries `ClipboardEvent('paste')` first, then falls back automatically to `DragEvent('drop')` and `<input type="file">`.
   - Extracts returned Google Drive / Docs links anywhere in Gemini's reply (bare text, CJK prose without spaces, markdown links, `<a href>` anchors, `google.com/url?q=` redirects, and open shadow DOM), skipping non-exportable folder links.
   - `drive.rs` wraps the local `gdrive` CLI (read-only operations, never `empty-trash`; resolves native `gdrive*.exe` directly with bounded timeouts to avoid `cmd.exe` expansion) with optional per-subprocess `drive.proxy` injection so you don't need a global/TUN proxy, plus direct WebView2 export (`fetch_drive_via_webview`) for explicit Drive/Docs URLs or IDs.
   - `gemini_health` (`GET /api/health`), `gemini_list_conversations` (`GET /api/conversations`, default `limit=20`), and mutating endpoints (`submit`, `batch`, `wait`, `followup`, `collect`, `policy`, `cancel`, `retry`, `delete`) return **compact summaries by default** (including `response_preview` and `attachment_results`); `wait` defaults to **240s** (default cap **300s**, configurable up to **600s**), returns **immediately** via condvar on completion, emits MCP `notifications/progress` when `progressToken` is supplied, and reports actual `waited_secs`, `timeout_cap_secs`, `next_action`, and `fallback`.
   - **Concurrent MCP stdio & reliability**: bounded worker threads eliminate head-of-line blocking, `notifications/cancelled` aborts all blocking waits (even without `progressToken`), `AppConfig` refreshes live on `gemini_update_config`, `state.json` compacts oversized responses with transparent artifact hydration, background WebView2 tabs pause GPU rendering (`put_IsVisible(false)`) while still supporting cold-tab `gemini_screenshot` captures, console JSON pushes pause while hidden, transient `__drive__` tabs auto-close after collection, adaptive poll intervals reduce idle CPU, follow-ups write per-turn `<conv_id>_t<N>.md` artifacts, and non-Docs Drive `/file/d/` links use native WebView2 download with error-page detection.

## Installation

### 1. Prerequisites

- **Windows 10/11 (x64)**
- **Microsoft Edge WebView2 Runtime** (preinstalled on Windows 11 and most Windows 10 systems)
- **Rust toolchain (stable)** — install from [rustup.rs](https://rustup.rs/)
- **Visual Studio Build Tools** with the **Desktop development with C++** workload (MSVC `x64` toolchain + Windows SDK)
- *(Optional)* **`gdrive` CLI** in `PATH` (or configured via `drive.gdrive_bin`) for Drive folder listing and tag-based search

### 2. Clone & Build

```powershell
git clone https://github.com/yaoming00268/gemini-web-mcp.git
cd gemini-web-mcp
cargo build --release
```

The compiled executable is at:

```text
target\release\gemini-web-mcp.exe
```

*(Optional)* Install onto your Cargo `bin` path:

```powershell
cargo install --path . --locked
```

### 3. Verify Build & Tests *(optional)*

```powershell
cargo test --no-fail-fast
cargo clippy --all-targets -- -D warnings
```

### 4. Install the Local Skill Bundle *(optional)*

```powershell
.\target\release\gemini-web-mcp.exe cli install-skill
# Or specify a custom destination:
.\target\release\gemini-web-mcp.exe cli install-skill --target "$env:USERPROFILE\.gemini\config\skills\gemini-web-worker"
```

This copies `skills/gemini-web-worker/` and writes `bin-path.txt` so `scripts/gwm.ps1` automatically locates your built binary.

### 5. Register as an MCP Server

Add the server to your MCP client configuration (replace the path with your actual checkout or `cargo install` path):

```json
{
  "mcpServers": {
    "gemini-web-mcp": {
      "command": "C:\\path\\to\\gemini-web-mcp\\target\\release\\gemini-web-mcp.exe",
      "args": ["mcp"]
    }
  }
}
```

Pass `"args": ["mcp", "--no-autostart"]` if you prefer not to auto-start the hidden background daemon on the first tool call.

### 6. First-Time Google Sign-In

```powershell
.\target\release\gemini-web-mcp.exe gui
```

Sign in to `https://gemini.google.com/app` manually inside the embedded browser pane (and solve any 2FA/CAPTCHA if prompted). Closing the window (`X`) hides it back to the background daemon; subsequent MCP/CLI calls work headlessly without reopening the window.

### 7. Optional Configuration (`config.json`)

Copy [config.example.json](config.example.json) to `%LOCALAPPDATA%\gemini-web-mcp\config.json` (created automatically on first run) to tune concurrency, typing cadence, selectors, or per-subprocess Google Drive proxy:

```json
{
  "drive": {
    "enabled": true,
    "gdrive_bin": "gdrive",
    "proxy": "http://127.0.0.1:8086",
    "default_export_format": "md"
  }
}
```

Setting `drive.proxy` injects `HTTP_PROXY` / `HTTPS_PROXY` only into the `gdrive` child process without enabling a system-wide proxy.

## Quick Start (CLI)

```powershell
# Background daemon (auto-started by MCP/CLI when needed)
.\target\release\gemini-web-mcp.exe daemon

# On-demand vector console GUI
.\target\release\gemini-web-mcp.exe gui
.\target\release\gemini-web-mcp.exe cli show
.\target\release\gemini-web-mcp.exe cli hide
.\target\release\gemini-web-mcp.exe cli shutdown

# Compact status & supported modes/models
.\target\release\gemini-web-mcp.exe cli status
.\target\release\gemini-web-mcp.exe cli modes
.\target\release\gemini-web-mcp.exe cli list
.\target\release\gemini-web-mcp.exe cli list --details

# Dry-run humanizer & typing telemetry
.\target\release\gemini-web-mcp.exe cli preview --prompt "Summarize architecture trade-offs" --humanize light --typing natural

# Task mode with pasted file, auto-packed directory, image, Drive file, and Drive link
.\target\release\gemini-web-mcp.exe cli submit --mode task `
  --attach .\notes.md `
  --attach-dir .\src `
  --strict-attachments `
  --image .\diagram.png `
  --drive-file "https://docs.google.com/document/d/<FILE_ID>/edit" `
  --drive-link "https://drive.google.com/file/d/<FILE_ID>/view" `
  --wait --prompt "Summarize the attached materials and highlight key risks"

# Multi-turn conversation (keep context, follow up, then flip policy & delete)
.\target\release\gemini-web-mcp.exe cli submit --title "Design" --mode task --keep-context --wait --prompt "Draft module boundaries"
.\target\release\gemini-web-mcp.exe cli send <conv_id> --wait --prompt "Expand error-handling strategy"
.\target\release\gemini-web-mcp.exe cli policy <conv_id> --keep false
.\target\release\gemini-web-mcp.exe cli delete <conv_id>

# Control & visual diagnostics
.\target\release\gemini-web-mcp.exe cli cancel <conv_id>
.\target\release\gemini-web-mcp.exe cli retry <conv_id> --reset-remote --wait
.\target\release\gemini-web-mcp.exe cli screenshot [conv_id] --out debug.png

# Parallel DAG batch
.\target\release\gemini-web-mcp.exe cli batch --file subtasks.json --wait

# Collect large output from Google Drive
.\target\release\gemini-web-mcp.exe cli drive-collect --tag GWM-<subtask_id> --format md
.\target\release\gemini-web-mcp.exe cli drive-collect --file "https://docs.google.com/document/d/<FILE_ID>/edit" --format txt

# Inspect / focus tab or run DOM selector diagnostics
.\target\release\gemini-web-mcp.exe cli open <conv_id>
.\target\release\gemini-web-mcp.exe cli probe
```

## MCP Tools (27)

| Tool | Purpose |
| --- | --- |
| `gemini_health` | Daemon, login, slot counts, latest DOM probe, and Drive status (compact by default; optional `include_conversations`, `events_limit`, `include_config`, `full`) |
| `gemini_list_modes` | Supported task modes, model aliases, humanization levels, typing presets, concurrency & wait defaults |
| `gemini_preview_humanize` | Dry-run humanizer, model recommendation, missing-attachment check, and typing cadence telemetry |
| `gemini_submit_subtask` | Dispatch one subtask (`task_mode`, `model`, `skills`, `attachments`, `attach_dirs`, `strict_attachments`, `upstream_mode`, `keep_context`, `drive_output`, `wait`) |
| `gemini_batch_dispatch` | Dispatch parallel DAG batch (`parent_task_id`, `subtasks[]`, `wait_all`) |
| `gemini_list_conversations` | List tracked conversations as compact summaries (optional `parent_task_id`, `state`, `include_details`) |
| `gemini_get_conversation` | Fetch one conversation with paged response output and telemetry (transparently re-hydrates compacted artifacts) |
| `gemini_wait_for_conversation` | Wait for a single conversation or batch to finish (with `notifications/progress` and cancellation support) |
| `gemini_send_followup` | Continue inside a kept conversation (preserves active model unless overridden) |
| `gemini_cancel_conversation` | Abort a queued, waiting, or running conversation and release its WebView2 tab immediately |
| `gemini_retry_conversation` | Re-queue a failed/crashed/cancelled/wall-paused conversation (optional `reset_remote`, `prompt`, `wait`) |
| `gemini_collect_result` | Force local harvest + SHA-256 artifact backup |
| `gemini_set_context_policy` | Switch `keep_context` / `auto_delete_on_collect` |
| `gemini_delete_conversation` | Delete remote Gemini chat (optionally purge local record) |
| `gemini_focus_conversation` | Focus a conversation tab (or `__login__`) in the GUI |
| `gemini_window` | Show, hide, or shut down the console window/daemon |
| `gemini_screenshot` | Capture a WebView2 PNG screenshot as an MCP `image` block for visual diagnostics |
| `gemini_probe_dom` | Run DOM selector & login/CAPTCHA/rate-limit probe (supports optional `url` on `https://gemini.google.com/*`) |
| `gemini_list_skills` | List Gemini Web skills |
| `gemini_create_skill` | Create a Gemini Web skill (`?skillEditor` or upload flow) |
| `gemini_delete_skill` | Delete a Gemini Web skill |
| `gemini_list_web_mcps` | List custom remote HTTPS MCP apps in Connected Apps (`/customize/connectors`) |
| `gemini_add_web_mcp` | Add a custom remote HTTPS MCP app (secrets delivered via `PostWebMessageAsJson`, never logged/echoed) |
| `gemini_remove_web_mcp` | Remove a custom remote HTTPS MCP app |
| `gemini_drive_list` | Read-only Drive listing/search via `gdrive` CLI |
| `gemini_drive_collect` | Collect Drive/Docs artifact (WebView2 direct export or `gdrive` CLI) |
| `gemini_update_config` | Inspect/update runtime configuration (synced live to MCP workers) |

## Upgrade & Uninstall

**Upgrade** (stop the running daemon first so the executable can be replaced cleanly):

```powershell
.\target\release\gemini-web-mcp.exe cli shutdown
git pull
cargo build --release
.\target\release\gemini-web-mcp.exe cli install-skill
```

**Uninstall**:

1. Stop the daemon: `.\target\release\gemini-web-mcp.exe cli shutdown`
2. Remove the MCP server entry from your client config.
3. Optionally delete `%LOCALAPPDATA%\gemini-web-mcp\` (local config, profiles, state, artifacts) and your installed skill folder (`%USERPROFILE%\.gemini\config\skills\gemini-web-worker`).

## License

[MIT](LICENSE)

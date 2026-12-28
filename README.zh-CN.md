# gemini-web-mcp

[English](README.md) | **简体中文** | [日本語](README.ja.md) | [한국어](README.ko.md)

使用 **Rust + 纯矢量 SVG 控制台 + 内置 Edge WebView2 浏览器** 构建的网页端 Gemini MCP 桥接工具，支持 AI Agent 将拆分后的子任务并行派发到 **Gemini 网页端任务模式**（`https://gemini.google.com/app`），具备类人类输入节奏、由 Agent 控制的上下文保留与防崩溃远端清理、附件发送以及 Google Drive 成果回收能力。

> **平台与风险说明**：内置 WebView2 目前仅支持 **Windows 10/11 (x64)**。真实内置浏览器与拟人键入节奏可降低自动化特征暴露风险，但无法承诺第三方账号政策下的零风险。登录、二次验证与验证码均由用户手动完成。

## 核心能力

1. **网页端 Gemini 任务模式、模型路由与快速粘贴输入**
   - `typing.rs`：默认 `paste` 预设（贝塞尔光标微移 + `ClipboardEvent('paste')` 原子粘贴提交，约 1s）；同时保留 `natural` / `fast` / `careful` 拟人逐字输入（IME 分词、标点/思考停顿、代码围栏外可选误触退格）。
   - `humanizer.rs`：`none` / `light` / `natural` 三档提示词拟人改写（完整保留代码块、行内代码与 URL 等技术载荷）。
   - 支持高阶 `model` 智能路由（默认 `auto_high`：前端/UI/SVG 优先 `neon` → `Neon High`/`氖 高`，后端/Rust/系统优先 `helium` → `Helium High`/`氦 高`，通用任务优先 `highest`；`auto` 保持当前模型），以及 `task`（「对话 | 任务」切换，区别于左侧栏 `/agent`）、`agent`、`deep_research`、`canvas`、`thinking`、`pro`、`flash`、`fast`、`default` 双语自适应切换。
   - **Gemini Web 技能（`@skill_name`）与自定义网页端 MCP**：支持 `skills: [...]` 无损调用技能芯片，提供 `gemini_list_skills` / `gemini_create_skill`（`?skillEditor` 手动或上传创建）/ `gemini_delete_skill`，支持 `gemini_list_web_mcps` / `gemini_add_web_mcp`（密钥经 WebView2 `PostWebMessageAsJson` 下发，绝不拼入 JS、落日志或回显）/ `gemini_remove_web_mcp`，并支持 `gemini_probe_dom(url=...)` 探测任意 `https://gemini.google.com/*` 页面。
   - 输出收取严格走正常可见 DOM（自动还原代码围栏）与合法 Google Drive 导出，并在 Stop / Input / Mode / Model 检测上支持 Shadow DOM（`queryAllDeep`）与隐藏标签页回退。
2. **多对话并行 DAG 调度 + 防崩溃及时回收删远端**
   - 支持按 `parent_task_id` 严格隔离的 `depends_on` 依赖编排（含环检测、多跳传递失败传播、可选 `upstream_mode`: `summary` | `attach_artifact` | `drive_link`）及并发槽位上限（默认 `6`，范围 `1–12`，带错峰启动抖动）。
   - **成果先落盘并校验 SHA-256，再删远端对话**。
   - **保留或删除完全由 Agent 决定**：`keep_context: false`（默认）完成后立即删除远端对话释放槽位防崩；`keep_context: true` 保留实时 `gemini_url` 与上下文供 `gemini_send_followup` 多轮追问；可随时调用 `gemini_set_context_policy` / `gemini_delete_conversation` 切换或删除，通过 `gemini_cancel_conversation` 中止卡住任务，或用 `gemini_retry_conversation` 重跑失败/崩溃/取消任务。
3. **内置 Edge WebView2 浏览器（默认无窗口后台守护）**
   - 不使用 Playwright / Selenium / `--enable-automation` / headless Chrome。
   - 所有并行对话共享同一个持久化 WebView2 登录会话，便于手动登录 Google、处理 2FA/验证码、查看任意对话的实时链接。
   - Agent 无需打开 GUI 即可通过后台 `daemon` 静默调用 MCP/CLI；矢量控制台（`gui` / `cli show`）按需唤起，点击 `X` 会隐藏回后台。
4. **纯矢量 SVG 控制台 GUI**
   - 零外部 CDN / 零位图依赖：交互式任务拓扑 DAG、并发与回收状态圆环仪表、键入间隔波形与贝塞尔光标轨迹图、并行对话池卡片、拟人预览试验台、谷歌云回收仓、设置与 MCP/Skill 片段。
5. **附件发送、Google Drive 与精简上下文接口**
   - 支持随提示词发送本地文件（`--attach`）、自动打包目录（`attach_dirs` / `--attach-dir`）、图片（`--image`）、内置会话拉取的云盘文件（`--drive-file`）以及云盘链接（`--drive-link`），可选 `strict_attachments`（`--strict-attachments`）在附件失败时立即报错。注入优先走 `ClipboardEvent('paste')`，未出现预览时自动回退至 `DragEvent('drop')` 和 `<input type="file">`。
   - 支持从 Gemini 回复任意位置提取 Google Drive / Docs 链接（裸链接、无空格中文正文、Markdown 链接、`<a href>` 锚点、`google.com/url?q=` 重定向及开放 shadow DOM），自动跳过文件夹链接。
   - `drive.rs` 封装本地 `gdrive` CLI（只读优先，绝不调用 `empty-trash`；优先直连原生 `gdrive*.exe` 并带超时控制以规避 `cmd.exe` 展开风险），支持 `drive.proxy` 仅向子进程注入代理而不开启全局/TUN 代理；同时支持通过内置 WebView2 会话直接拉取/导出显式指定的 Drive/Docs 链接或 ID（`fetch_drive_via_webview`）。
   - `gemini_health`（`GET /api/health`）、`gemini_list_conversations`（默认 `limit=20`）及 `submit` / `batch` / `wait` / `followup` / `collect` / `policy` / `cancel` / `retry` / `delete` **默认返回精简摘要**（含 `response_preview` 与 `attachment_results`）；`wait` 默认 **240s**（默认封顶 **300s**，可配至 **600s**），任务完成瞬间通过条件变量**立即回传**，并在传入 `progressToken` 时发送 MCP `notifications/progress` 心跳，同时返回真实耗时 `waited_secs`、`timeout_cap_secs`、`next_action` 与 `fallback`。
   - **并发 MCP stdio 与可靠性优化**：有界工作线程消除队头阻塞，`notifications/cancelled` 可中断所有阻塞等待（无 `progressToken` 同样生效），`gemini_update_config` 实时刷新 `AppConfig`，`state.json` 对超大产物自动落盘压缩并在读取时从 artifact 透明回填；后台/隐藏 WebView2 标签停止 GPU 渲染（`put_IsVisible(false)`）且支持冷标签 `gemini_screenshot` 正常出图，窗口隐藏时暂停控制台 JSON 推送，`__drive__` 临时标签采集完成后自动关闭，自适应轮询间隔降低长任务 CPU 占用，多轮追问按轮次写入 `<conv_id>_t<N>.md` 避免覆写，非 Docs 的 `/file/d/` 云盘文件走 WebView2 原生下载并拦截 Google 错误页。

## 安装方法

### 1. 环境要求

- **Windows 10/11 (x64)**
- **Microsoft Edge WebView2 Runtime**（Windows 11 及多数 Windows 10 已内置）
- **Rust 工具链（stable）**：从 [rustup.rs](https://rustup.rs/) 安装
- **Visual Studio Build Tools**，勾选 **使用 C++ 的桌面开发**（MSVC `x64` 工具链与 Windows SDK）
- *（可选）* 将 **`gdrive` CLI** 加入 `PATH`（或在配置中指定 `drive.gdrive_bin`），用于云盘目录列举与按标签搜索

### 2. 克隆与编译

```powershell
git clone https://github.com/yaoming00268/gemini-web-mcp.git
cd gemini-web-mcp
cargo build --release
```

编译产物位于：

```text
target\release\gemini-web-mcp.exe
```

*（可选）* 安装到 Cargo `bin` 目录：

```powershell
cargo install --path . --locked
```

### 3. 运行测试与静态检查 *（可选）*

```powershell
cargo test --no-fail-fast
cargo clippy --all-targets -- -D warnings
```

### 4. 安装本地 Skill 技能包 *（可选）*

```powershell
.\target\release\gemini-web-mcp.exe cli install-skill
# 也可自定义目标目录：
.\target\release\gemini-web-mcp.exe cli install-skill --target "$env:USERPROFILE\.gemini\config\skills\gemini-web-worker"
```

该命令会复制 `skills/gemini-web-worker/` 并写入 `bin-path.txt`，让 `scripts/gwm.ps1` 自动定位编译好的可执行文件。

### 5. 注册 MCP 服务器

在你的 MCP 客户端配置文件中添加（请替换为实际路径）：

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

若不希望首次调用时自动拉起隐藏后台 daemon，可将 `args` 改为 `["mcp", "--no-autostart"]`。

### 6. 首次登录 Google Gemini

```powershell
.\target\release\gemini-web-mcp.exe gui
```

在内置浏览器窗口中手动登录 `https://gemini.google.com/app`（如需 2FA/验证码请手动完成）。关闭窗口（点 `X`）后服务会继续隐藏运行在后台，后续 Agent 调用无需再开窗。

### 7. 可选配置（`config.json`）

首次运行会自动创建 `%LOCALAPPDATA%\gemini-web-mcp\config.json`（也可参考 [config.example.json](config.example.json)）。如需为 `gdrive` 子进程单独注入代理而不开启全局/TUN 代理：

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

## 快速开始（CLI）

```powershell
# 后台无窗口常驻（Agent 调用 mcp/cli 时也会自动静默拉起）
.\target\release\gemini-web-mcp.exe daemon

# 按需控制矢量控制台窗口或彻底退出后台服务
.\target\release\gemini-web-mcp.exe gui
.\target\release\gemini-web-mcp.exe cli show
.\target\release\gemini-web-mcp.exe cli hide
.\target\release\gemini-web-mcp.exe cli shutdown

# 精简状态、模式列表与会话列表（可按需传 --conversations / --events N / --config / --full / --details）
.\target\release\gemini-web-mcp.exe cli status
.\target\release\gemini-web-mcp.exe cli modes
.\target\release\gemini-web-mcp.exe cli list
.\target\release\gemini-web-mcp.exe cli list --details

# 拟人与键入节奏干跑预览
.\target\release\gemini-web-mcp.exe cli preview --prompt "整理架构权衡点" --humanize light --typing natural

# 在任务模式下附带本地文件、自动打包目录、图片、云盘文件与云盘链接发送
.\target\release\gemini-web-mcp.exe cli submit --mode task `
  --attach .\notes.md `
  --attach-dir .\src `
  --strict-attachments `
  --image .\diagram.png `
  --drive-file "https://docs.google.com/document/d/<FILE_ID>/edit" `
  --drive-link "https://drive.google.com/file/d/<FILE_ID>/view" `
  --wait --prompt "结合附件输出要点"

# 多轮上下文保留 -> 追问 -> 切换策略并删除远端
.\target\release\gemini-web-mcp.exe cli submit --title "主设计" --mode task --keep-context --wait --prompt "先拟定模块边界"
.\target\release\gemini-web-mcp.exe cli send <conv_id> --wait --prompt "展开错误处理策略"
.\target\release\gemini-web-mcp.exe cli policy <conv_id> --keep false
.\target\release\gemini-web-mcp.exe cli delete <conv_id>

# 任务控制与视觉诊断
.\target\release\gemini-web-mcp.exe cli cancel <conv_id>
.\target\release\gemini-web-mcp.exe cli retry <conv_id> --reset-remote --wait
.\target\release\gemini-web-mcp.exe cli screenshot [conv_id] --out debug.png

# 并行 DAG 批次
.\target\release\gemini-web-mcp.exe cli batch --file subtasks.json --wait

# 谷歌云大输出回收
.\target\release\gemini-web-mcp.exe cli drive-collect --tag GWM-<subtask_id> --format md
.\target\release\gemini-web-mcp.exe cli drive-collect --file "https://docs.google.com/document/d/<FILE_ID>/edit" --format txt

# 聚焦标签页 / DOM 选择器探针
.\target\release\gemini-web-mcp.exe cli open <conv_id>
.\target\release\gemini-web-mcp.exe cli probe
```

## MCP 工具清单（27 个）

| 工具名 | 说明 |
| --- | --- |
| `gemini_health` | 服务、登录、槽位、最新 DOM 探针与 Drive 状态（默认精简；可选 `include_conversations`、`events_limit`、`include_config`、`full`） |
| `gemini_list_modes` | 列出支持的任务模式、模型别名、拟人档位、键入预设及并发/等待默认项 |
| `gemini_preview_humanize` | 干跑预览拟人改写、模型推荐、缺失附件检测与键入遥测 |
| `gemini_submit_subtask` | 派发单个子任务（`task_mode`、`model`、`skills`、`attachments`、`attach_dirs`、`strict_attachments`、`upstream_mode`、`keep_context`、`drive_output`、`wait`） |
| `gemini_batch_dispatch` | 并行派发 DAG 批次（`parent_task_id`、`subtasks[]`、`wait_all`） |
| `gemini_list_conversations` | 列出精简会话摘要（可选 `parent_task_id`、`state`、`include_details`） |
| `gemini_get_conversation` | 获取单个会话详情（支持大输出分页、遥测与 artifact 透明回填） |
| `gemini_wait_for_conversation` | 等待单个会话或整个批次到达终态（支持 `notifications/progress` 与取消） |
| `gemini_send_followup` | 在保留上下文的会话中继续追问（未显式指定时保持原模型） |
| `gemini_cancel_conversation` | 中止排队、等待或运行中的会话并立即释放 WebView2 标签槽位 |
| `gemini_retry_conversation` | 重新入队失败/崩溃/取消/遇墙会话（可选 `reset_remote`、`prompt`、`wait`） |
| `gemini_collect_result` | 强制落盘回收并校验 SHA-256 |
| `gemini_set_context_policy` | 动态切换 `keep_context` / `auto_delete_on_collect` |
| `gemini_delete_conversation` | 删除远端 Gemini 对话（可选清除本地记录） |
| `gemini_focus_conversation` | 在 GUI 中聚焦指定对话或 `__login__` |
| `gemini_window` | 显示、隐藏控制台窗口或关闭后台服务 |
| `gemini_screenshot` | 截取 WebView2 页面 PNG 并以 MCP `image` 块返回用于视觉诊断 |
| `gemini_probe_dom` | 运行 DOM 选择器与登录/验证码/限流诊断探针（支持 `https://gemini.google.com/*`） |
| `gemini_list_skills` | 列出 Gemini Web 技能 |
| `gemini_create_skill` | 创建 Gemini Web 技能（`?skillEditor` 或上传流程） |
| `gemini_delete_skill` | 删除 Gemini Web 技能 |
| `gemini_list_web_mcps` | 列出关联应用（`/customize/connectors`）中的自定义远程 HTTPS MCP |
| `gemini_add_web_mcp` | 添加自定义远程 HTTPS MCP（密钥经 `PostWebMessageAsJson` 下发，绝不回显/落日志） |
| `gemini_remove_web_mcp` | 移除自定义远程 HTTPS MCP |
| `gemini_drive_list` | 通过 `gdrive` CLI 只读列出/检索云盘文件 |
| `gemini_drive_collect` | 回收 Drive/Docs 成果（支持 WebView2 直导或 `gdrive` CLI） |
| `gemini_update_config` | 查看/更新运行时配置（热同步至 MCP 工作线程） |

## 升级与卸载

**升级**（请先停止后台 daemon 以避免 exe 文件被占用）：

```powershell
.\target\release\gemini-web-mcp.exe cli shutdown
git pull
cargo build --release
.\target\release\gemini-web-mcp.exe cli install-skill
```

**卸载**：

1. 停止后台服务：`.\target\release\gemini-web-mcp.exe cli shutdown`
2. 从 MCP 客户端配置中移除 `gemini-web-mcp` 条目。
3. 按需删除 `%LOCALAPPDATA%\gemini-web-mcp\`（本地配置、浏览器登录态、状态与产出归档）以及已安装的 skill 目录（`%USERPROFILE%\.gemini\config\skills\gemini-web-worker`）。

## 许可证

[MIT](LICENSE)

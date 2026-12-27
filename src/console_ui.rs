/// Hand-crafted pure-vector SVG Console UI (zero external CDN or raster assets).
/// Communicates with the Rust host via `window.ipc.postMessage(JSON.stringify(...))`.
pub const CONSOLE_HTML: &str = r##"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>Gemini Web MCP · 矢量控制台</title>
<style>
  :root {
    --bg: #080d16;
    --bg-elev: #0f1726;
    --bg-card: #121c2e;
    --bg-card-hover: #17243b;
    --line: rgba(118, 152, 214, 0.16);
    --line-strong: rgba(94, 211, 243, 0.38);
    --text: #e6eefc;
    --muted: #8ea3c4;
    --cyan: #38bdf8;
    --violet: #a78bfa;
    --emerald: #34d399;
    --amber: #fbbf24;
    --rose: #fb7185;
    --mono: "Cascadia Code", "JetBrains Mono", Consolas, monospace;
    --sans: "Microsoft YaHei UI", "PingFang SC", "Segoe UI", system-ui, sans-serif;
  }
  * { box-sizing: border-box; margin: 0; padding: 0; }
  html, body { height: 100%; width: 100%; background: var(--bg); color: var(--text); font-family: var(--sans); overflow: hidden; font-size: 13px; }
  body {
    background-image:
      linear-gradient(rgba(56,189,248,0.03) 1px, transparent 1px),
      linear-gradient(90deg, rgba(56,189,248,0.03) 1px, transparent 1px);
    background-size: 28px 28px;
  }
  .app { display: grid; grid-template-rows: 52px 1fr; height: 100vh; width: 100vw; }
  .topbar {
    display: flex; align-items: center; justify-content: space-between;
    padding: 0 14px; background: rgba(10,16,28,0.94); border-bottom: 1px solid var(--line);
    gap: 10px;
  }
  .brand { display: flex; align-items: center; gap: 10px; min-width: 220px; }
  .brand-title { font-weight: 700; font-size: 14px; letter-spacing: 0.3px; }
  .brand-sub { font-size: 11px; color: var(--muted); font-family: var(--mono); }
  .nav-pills { display: flex; gap: 4px; background: #0a1220; border: 1px solid var(--line); border-radius: 9px; padding: 3px; }
  .nav-btn {
    border: 0; background: transparent; color: var(--muted); padding: 5px 10px; border-radius: 6px;
    cursor: pointer; display: flex; align-items: center; gap: 5px; font-size: 12px; transition: 0.14s;
  }
  .nav-btn:hover { color: var(--text); background: rgba(56,189,248,0.08); }
  .nav-btn.active { color: #05111e; background: linear-gradient(135deg, var(--cyan), #7dd3fc); font-weight: 600; }
  .top-actions { display: flex; align-items: center; gap: 8px; }
  .pill-status {
    display: inline-flex; align-items: center; gap: 6px; font-size: 11px; font-family: var(--mono);
    padding: 4px 9px; border-radius: 999px; border: 1px solid var(--line); background: var(--bg-elev);
  }
  .dot { width: 7px; height: 7px; border-radius: 50%; background: var(--amber); box-shadow: 0 0 8px currentColor; }
  .dot.ok { background: var(--emerald); color: var(--emerald); }
  .dot.warn { background: var(--amber); color: var(--amber); }
  .dot.err { background: var(--rose); color: var(--rose); }

  .btn {
    border: 1px solid var(--line); background: var(--bg-card); color: var(--text);
    padding: 5px 10px; border-radius: 7px; cursor: pointer; font-size: 12px;
    display: inline-flex; align-items: center; gap: 5px; transition: 0.14s;
  }
  .btn:hover { border-color: var(--line-strong); background: var(--bg-card-hover); }
  .btn.primary { background: linear-gradient(135deg, #0ea5e9, #6366f1); border-color: transparent; color: #fff; font-weight: 600; }
  .btn.danger { border-color: rgba(251,113,133,0.45); color: #fecdd3; }
  .btn.danger:hover { background: rgba(251,113,133,0.16); }
  .btn.sm { padding: 3px 7px; font-size: 11px; }

  .body { display: grid; grid-template-columns: 1fr; overflow: hidden; position: relative; }
  .body.split { grid-template-columns: 440px 1fr; }
  .body.focus { grid-template-columns: 1fr; }
  .main-pane { overflow-y: auto; padding: 14px; display: flex; flex-direction: column; gap: 12px; }
  .body.focus .main-pane { display: none; }
  .browser-slot {
    position: relative; background: #05080f; border-left: 1px solid var(--line);
    display: none; flex-direction: column;
  }
  .body.split .browser-slot, .body.focus .browser-slot { display: flex; }
  .browser-bar {
    height: 36px; display: flex; align-items: center; justify-content: space-between;
    padding: 0 10px; background: #0b1220; border-bottom: 1px solid var(--line); gap: 8px;
  }
  .browser-bar .btn { white-space: nowrap; flex-shrink: 0; }
  .url-chip {
    flex: 1; font-family: var(--mono); font-size: 11px; color: #bae6fd; background: #070d18;
    border: 1px solid var(--line); border-radius: 5px; padding: 3px 8px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
  }
  .browser-host { flex: 1; position: relative; display: flex; align-items: center; justify-content: center; color: var(--muted); }

  .kpi-grid { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 10px; }
  .kpi-card {
    background: var(--bg-card); border: 1px solid var(--line); border-radius: 12px; padding: 12px;
    display: flex; align-items: center; gap: 12px;
  }
  .kpi-val { font-size: 20px; font-weight: 700; font-family: var(--mono); }
  .kpi-lbl { font-size: 11px; color: var(--muted); }

  .card {
    background: var(--bg-card); border: 1px solid var(--line); border-radius: 12px; padding: 12px;
    display: flex; flex-direction: column; gap: 10px;
  }
  .card-hdr { display: flex; align-items: center; justify-content: space-between; gap: 8px; }
  .card-title { font-weight: 600; font-size: 13px; display: flex; align-items: center; gap: 7px; }
  .muted { color: var(--muted); font-size: 11px; }
  .mono { font-family: var(--mono); }

  .conv-list { display: flex; flex-direction: column; gap: 8px; }
  .conv-card {
    background: #0d1525; border: 1px solid var(--line); border-radius: 10px; padding: 10px;
    display: flex; flex-direction: column; gap: 6px; transition: 0.14s;
  }
  .conv-card:hover { border-color: var(--line-strong); }
  .conv-card.selected { border-color: var(--cyan); box-shadow: 0 0 0 1px rgba(56,189,248,0.28) inset; }
  .conv-row { display: flex; align-items: center; justify-content: space-between; gap: 8px; flex-wrap: wrap; }
  .badge {
    display: inline-flex; align-items: center; gap: 4px; padding: 2px 7px; border-radius: 999px;
    font-size: 10px; font-family: var(--mono); border: 1px solid var(--line); background: #142136; color: #dbeafe;
  }
  .badge.ok { border-color: rgba(52,211,153,0.45); color: #6ee7b7; background: rgba(52,211,153,0.1); }
  .badge.run { border-color: rgba(56,189,248,0.5); color: #7dd3fc; background: rgba(56,189,248,0.12); }
  .badge.keep { border-color: rgba(167,139,250,0.5); color: #ddd6fe; background: rgba(167,139,250,0.12); }
  .badge.warn { border-color: rgba(251,191,36,0.5); color: #fde68a; background: rgba(251,191,36,0.12); }
  .badge.err { border-color: rgba(251,113,133,0.5); color: #fecdd3; background: rgba(251,113,133,0.12); }

  input, textarea, select {
    width: 100%; background: #09101d; color: var(--text); border: 1px solid var(--line);
    border-radius: 7px; padding: 6px 9px; font-family: inherit; font-size: 12px; outline: none;
  }
  input:focus, textarea:focus, select:focus { border-color: var(--cyan); }
  textarea { min-height: 76px; resize: vertical; font-family: var(--mono); font-size: 12px; }
  .grid-2 { display: grid; grid-template-columns: 1fr 1fr; gap: 10px; }
  .grid-3 { display: grid; grid-template-columns: repeat(3, 1fr); gap: 10px; }
  label.fld { display: flex; flex-direction: column; gap: 4px; font-size: 11px; color: var(--muted); }
  .pre {
    background: #070d18; border: 1px solid var(--line); border-radius: 8px; padding: 9px;
    font-family: var(--mono); font-size: 11px; white-space: pre-wrap; word-break: break-word;
    max-height: 220px; overflow-y: auto; color: #dbeafe;
  }
  .log-list { display: flex; flex-direction: column; gap: 4px; max-height: 360px; overflow-y: auto; font-family: var(--mono); font-size: 11px; }
  .log-row { padding: 4px 8px; border-radius: 5px; background: #0a1220; border-left: 3px solid var(--cyan); display: flex; gap: 8px; }
  .log-row.warn { border-left-color: var(--amber); }
  .log-row.error { border-left-color: var(--rose); }
  .toast {
    position: fixed; right: 16px; bottom: 16px; background: #0f172a; border: 1px solid var(--cyan);
    color: var(--text); padding: 8px 12px; border-radius: 8px; font-size: 12px;
    box-shadow: 0 8px 30px rgba(0,0,0,0.45); opacity: 0; pointer-events: none; transition: 0.2s; z-index: 99;
  }
  .toast.show { opacity: 1; }
  .hidden { display: none !important; }
</style>
</head>
<body>
<div class="app">
  <header class="topbar">
    <div class="brand">
      <svg width="28" height="28" viewBox="0 0 32 32" fill="none">
        <defs>
          <linearGradient id="gBrand" x1="0" y1="0" x2="32" y2="32">
            <stop offset="0%" stop-color="#38bdf8"/>
            <stop offset="100%" stop-color="#a78bfa"/>
          </linearGradient>
        </defs>
        <rect x="2" y="2" width="28" height="28" rx="8" fill="#0d1729" stroke="url(#gBrand)" stroke-width="1.5"/>
        <path d="M16 6 C16.6 12.2 19.8 15.4 26 16 C19.8 16.6 16.6 19.8 16 26 C15.4 19.8 12.2 16.6 6 16 C12.2 15.4 15.4 12.2 16 6 Z" fill="url(#gBrand)"/>
        <circle cx="16" cy="16" r="10.5" stroke="#38bdf8" stroke-opacity="0.28" stroke-dasharray="3 3"/>
      </svg>
      <div>
        <div class="brand-title">Gemini Web MCP 矢量控制台</div>
        <div class="brand-sub" id="bridgeInfo">127.0.0.1 · WebView2 Embedded</div>
      </div>
    </div>

    <nav class="nav-pills">
      <button class="nav-btn active" data-view="dashboard" onclick="setView('dashboard')">
        <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><rect x="3" y="3" width="7" height="7" rx="1"/><rect x="14" y="3" width="7" height="7" rx="1"/><rect x="3" y="14" width="7" height="7" rx="1"/><rect x="14" y="14" width="7" height="7" rx="1"/></svg>
        总览拓扑
      </button>
      <button class="nav-btn" data-view="split" onclick="setView('split')">
        <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><rect x="3" y="4" width="18" height="16" rx="2"/><line x1="10" y1="4" x2="10" y2="20"/></svg>
        分屏浏览器
      </button>
      <button class="nav-btn" data-view="focus" onclick="setView('focus')">
        <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><rect x="3" y="4" width="18" height="16" rx="2"/><circle cx="8" cy="8" r="1.2"/></svg>
        专注登录
      </button>
      <button class="nav-btn" data-view="human" onclick="setView('human')">
        <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M3 12h4l3-7 4 14 3-7h4"/></svg>
        拟人输入
      </button>
      <button class="nav-btn" data-view="drive" onclick="setView('drive')">
        <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M12 3l8 14H4L12 3z"/><path d="M8 17h12"/></svg>
        谷歌云
      </button>
      <button class="nav-btn" data-view="settings" onclick="setView('settings')">
        <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><circle cx="12" cy="12" r="3"/><path d="M12 2v3M12 19v3M4.9 4.9l2.1 2.1M17 17l2.1 2.1M2 12h3M19 12h3M4.9 19.1L7 17M17 7l2.1-2.1"/></svg>
        设置/Skill
      </button>
    </nav>

    <div class="top-actions">
      <div class="pill-status" id="loginPill"><span class="dot warn" id="loginDot"></span><span id="loginText">检查中</span></div>
      <button class="btn sm" onclick="sendIpc({type:'probe'})">探测DOM</button>
      <button class="btn sm primary" onclick="openLoginBrowser()">登录/查看</button>
    </div>
  </header>

  <div class="body" id="layoutBody">
    <main class="main-pane" id="mainPane">
      <!-- DASHBOARD VIEW -->
      <section id="view-dashboard">
        <div class="kpi-grid" id="kpiGrid"></div>

        <div class="card">
          <div class="card-hdr">
            <div class="card-title">
              <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="#38bdf8" stroke-width="2"><circle cx="5" cy="12" r="3"/><circle cx="19" cy="6" r="3"/><circle cx="19" cy="18" r="3"/><path d="M8 11l8-4M8 13l8 4"/></svg>
              矢量任务拓扑 DAG（Agent → 并行对话池 → 谷歌云成果仓）
            </div>
            <span class="muted">点击任意对话节点切换至内置浏览器查看链接</span>
          </div>
          <svg id="dagSvg" viewBox="0 0 920 260" style="width:100%;height:260px;background:#070d18;border-radius:9px;border:1px solid var(--line)"></svg>
        </div>

        <div class="card">
          <div class="card-hdr">
            <div class="card-title">快速派发子任务（测试 / 手动分发）</div>
            <span class="muted">保留上下文与删除策略均由 Agent 或此处显式控制</span>
          </div>
          <div class="grid-3">
            <label class="fld">标题<input id="qTitle" placeholder="如：架构方案评审"/></label>
            <label class="fld">任务模式<select id="qMode">
              <option value="task">task (任务模式)</option>
              <option value="agent">agent (Agent 模式)</option>
              <option value="deep_research">deep_research (深度研究)</option>
              <option value="canvas">canvas (画布)</option>
              <option value="thinking">thinking (深度思考)</option>
              <option value="pro">pro</option>
              <option value="flash">flash</option>
              <option value="default">default</option>
            </select></label>
            <label class="fld">大输出策略<select id="qDrive">
              <option value="auto">auto (自动判断)</option>
              <option value="force">force (输出至谷歌云)</option>
              <option value="off">off (仅对话返回)</option>
            </select></label>
          </div>
          <label class="fld">子任务提示词<textarea id="qPrompt" placeholder="输入由 Agent 拟定的子任务提示词..."></textarea></label>
          <div class="conv-row">
            <div style="display:flex;gap:14px;align-items:center">
              <label style="display:flex;gap:5px;align-items:center;cursor:pointer"><input type="checkbox" id="qKeep" style="width:auto"/> 保留上下文 (keep_context)</label>
              <select id="qHuman" style="width:150px">
                <option value="light">拟人: light</option>
                <option value="natural">拟人: natural</option>
                <option value="none">拟人: none</option>
              </select>
              <select id="qTyping" style="width:165px">
                <option value="paste" selected>输入: paste (推荐)</option>
                <option value="natural">键入: natural</option>
                <option value="careful">键入: careful</option>
                <option value="stealth">键入: stealth</option>
                <option value="brisk">键入: brisk</option>
              </select>
            </div>
            <button class="btn primary" onclick="submitQuickTask()">派发至并行队列</button>
          </div>
        </div>

        <div class="card">
          <div class="card-hdr">
            <div class="card-title">并行对话池与成果回收</div>
            <span class="muted" id="poolCount">0 个对话</span>
          </div>
          <div class="conv-list" id="convList"></div>
        </div>

        <div class="card">
          <div class="card-hdr"><div class="card-title">实时事件日志</div></div>
          <div class="log-list" id="logList"></div>
        </div>
      </section>

      <!-- HUMAN INPUT TELEMETRY & PLAYGROUND -->
      <section id="view-human" class="hidden">
        <div class="card">
          <div class="card-hdr"><div class="card-title">拟人化提示词 & 键入节奏矢量预览</div></div>
          <div class="grid-3">
            <label class="fld">拟人化改写<select id="hMode"><option value="light">light</option><option value="natural">natural</option><option value="none">none</option></select></label>
            <label class="fld">输入预设<select id="hPreset"><option value="paste" selected>paste (推荐)</option><option value="natural">natural</option><option value="careful">careful</option><option value="stealth">stealth</option><option value="brisk">brisk</option></select></label>
            <label class="fld">谷歌云提示<select id="hDrive"><option value="auto">auto</option><option value="force">force</option><option value="off">off</option></select></label>
          </div>
          <label class="fld">原始提示词<textarea id="hPrompt">### TASK
- 分析 WebSocket 断线重连状态机
- 给出 Rust 代码示例
CONSTRAINTS: 不要省略错误处理。</textarea></label>
          <div><button class="btn primary" onclick="runHumanPreview()">生成拟人计划与矢量波形</button></div>
          <div class="pre" id="hOutput">点击按钮查看拟人改写与打字调度...</div>
        </div>

        <div class="grid-2">
          <div class="card">
            <div class="card-hdr"><div class="card-title">键入间隔矢量波形（ms）</div><span class="muted mono" id="waveMeta">-</span></div>
            <svg id="waveSvg" viewBox="0 0 420 170" style="width:100%;height:170px;background:#070d18;border-radius:8px;border:1px solid var(--line)"></svg>
          </div>
          <div class="card">
            <div class="card-hdr"><div class="card-title">三次贝塞尔光标移动轨迹</div><span class="muted mono" id="bezierMeta">-</span></div>
            <svg id="bezierSvg" viewBox="0 0 420 170" style="width:100%;height:170px;background:#070d18;border-radius:8px;border:1px solid var(--line)"></svg>
          </div>
        </div>
      </section>

      <!-- GOOGLE DRIVE COLLECTOR -->
      <section id="view-drive" class="hidden">
        <div class="card">
          <div class="card-hdr">
            <div class="card-title">谷歌云大输出回收仓（内置浏览器会话直收优先 / gdrive readonly 回退）</div>
            <span class="badge" id="driveStatusBadge">检测中</span>
          </div>
          <div class="grid-3">
            <label class="fld">目录 ID（留空使用配置默认）<input id="dFolder" placeholder="Google Drive Folder ID"/></label>
            <label class="fld">搜索关键词 / 标记<input id="dQuery" placeholder="如 GWM-subtask_1"/></label>
            <label class="fld">导出格式<select id="dFormat"><option value="md">md</option><option value="txt">txt</option><option value="html">html</option><option value="csv">csv</option><option value="pdf">pdf</option></select></label>
          </div>
          <div style="display:flex;gap:8px;flex-wrap:wrap">
            <button class="btn" onclick="sendIpc({type:'drive_list',folder_id:v('dFolder'),query:v('dQuery')})">列出/搜索云盘文件</button>
            <input id="dFileRef" placeholder="直接粘贴 Google Drive 文件 ID 或 URL 回收..." style="flex:1"/>
            <button class="btn primary" onclick="sendIpc({type:'drive_collect',file_id:v('dFileRef'),artifact_tag:v('dQuery'),folder_id:v('dFolder'),export_format:v('dFormat')})">收取成果到本地</button>
          </div>
          <div class="conv-list" id="driveList"></div>
          <div class="pre" id="drivePreview">尚未收取云盘文件预览。</div>
        </div>
      </section>

      <!-- SETTINGS & SKILL SNIPPETS -->
      <section id="view-settings" class="hidden">
        <div class="card">
          <div class="card-hdr"><div class="card-title">运行与防风控参数</div></div>
          <div class="grid-3">
            <label class="fld">最大并行对话数 (1-12)<input id="sConc" type="number" min="1" max="12"/></label>
            <label class="fld">基准打字速度 CPM<input id="sCpm" type="number" min="60" max="1200"/></label>
            <label class="fld">模拟误触纠错概率 (0-0.08)<input id="sTypo" type="number" step="0.005" min="0" max="0.08"/></label>
            <label class="fld">默认任务模式<input id="sMode"/></label>
            <label class="fld">谷歌云默认目录 ID<input id="sDriveFolder"/></label>
            <label class="fld">大输出自动阈值 (chars)<input id="sDriveThresh" type="number"/></label>
            <label class="fld">gdrive 独立代理（仅注入子进程）<input id="sDriveProxy" placeholder="http://127.0.0.1:8086"/></label>
            <label class="fld">gdrive 命令路径<input id="sDriveBin" placeholder="gdrive 或独立 gdrive.cmd"/></label>
          </div>
          <div class="conv-row">
            <label style="display:flex;gap:6px;align-items:center"><input type="checkbox" id="sAutoDel" style="width:auto"/> 非保留对话完成后自动删除远端对话（先落盘校验）</label>
            <div style="display:flex;gap:8px">
              <button class="btn" onclick="sendIpc({type:'hide_window'})">隐藏到后台</button>
              <button class="btn danger" onclick="sendIpc({type:'shutdown_daemon'})">退出后台服务</button>
              <button class="btn primary" onclick="saveSettings()">保存配置</button>
            </div>
          </div>
          <div class="pre" id="diagBox" style="max-height:140px">尚未执行 DOM 探测。</div>
        </div>
        <div class="card">
          <div class="card-hdr"><div class="card-title">MCP 接入配置与本地 Skill 调用命令</div></div>
          <div class="pre" id="mcpSnippet"></div>
        </div>
      </section>

      <!-- SPLIT SIDE CONV RAIL (shown only when in split mode) -->
      <section id="view-split-rail" class="hidden">
        <div class="card">
          <div class="card-hdr">
            <div class="card-title">并行对话切换</div>
            <button class="btn sm primary" onclick="openLoginBrowser()">登录页</button>
          </div>
          <div class="conv-list" id="splitConvList"></div>
        </div>
      </section>
    </main>

    <!-- EMBEDDED WEBVIEW2 VIEWPORT SLOT -->
    <aside class="browser-slot" id="browserSlot">
      <div class="browser-bar">
        <button class="btn sm" id="btnNavBack" title="后退">←</button>
        <button class="btn sm" id="btnNavReload" title="刷新">↻</button>
        <button class="btn sm" id="btnFocusLogin">登录首页</button>
        <select id="focusConvSelect" style="width:190px;padding:3px 6px;font-size:11px" title="切换并行对话"></select>
        <div class="url-chip" id="activeUrlChip">https://gemini.google.com/app</div>
        <button class="btn sm" id="btnCopyActiveUrl">复制链接</button>
        <button class="btn sm" id="btnProbeBar">探测</button>
        <button class="btn sm" id="btnBackDash">返回总览</button>
      </div>
      <div class="browser-host" id="browserHost">
        <span>正在挂载内置 WebView2 浏览器...</span>
      </div>
    </aside>
  </div>
</div>
<div class="toast" id="toast"></div>

<script>
let state = null;
let view = 'dashboard';
let selectedConvId = null;
let settingsDirty = false;
let settingsHydrated = false;
let lastConvSig = '';
let lastLogSig = '';
let lastFocusOptsSig = '';

function reportClientError(msg) {
  try { toast('UI 错误: ' + msg); } catch (_) {}
  try { sendIpc({ type: 'client_error', message: String(msg) }); } catch (_) {}
}
window.addEventListener('error', e => reportClientError(`${e.message} @ ${e.lineno}:${e.colno}`));
window.addEventListener('unhandledrejection', e => reportClientError(String(e.reason)));

function v(id) { return String(document.getElementById(id)?.value ?? '').trim(); }
function parseNumOr(id, fallback) {
  const raw = v(id);
  if (raw === '') return fallback;
  const n = Number(raw);
  return Number.isFinite(n) ? n : fallback;
}
function sendIpc(msg) {
  if (window.ipc && window.ipc.postMessage) {
    window.ipc.postMessage(JSON.stringify(msg));
  }
}
function toast(msg) {
  const el = document.getElementById('toast');
  if (!el) return;
  el.textContent = msg;
  el.classList.add('show');
  clearTimeout(window.__toastTimer);
  window.__toastTimer = setTimeout(() => el.classList.remove('show'), 2600);
}
function esc(s) {
  return String(s ?? '').replace(/[&<>"']/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
}
function copyText(t) {
  const text = String(t || '');
  const fallback = () => {
    const ta = document.createElement('textarea');
    ta.value = text;
    ta.style.position = 'fixed';
    ta.style.opacity = '0';
    document.body.appendChild(ta);
    ta.select();
    try {
      document.execCommand('copy');
      toast('已复制: ' + text.slice(0, 48));
    } catch (_) {
      toast('复制失败，请手动复制');
    }
    document.body.removeChild(ta);
  };
  if (navigator.clipboard && navigator.clipboard.writeText) {
    navigator.clipboard.writeText(text).then(() => toast('已复制: ' + text.slice(0, 48))).catch(fallback);
  } else {
    fallback();
  }
}
function currentActiveUrl() {
  if (!state) return 'https://gemini.google.com/app';
  const hit = state.conversations.find(c => c.conv_id === state.active_conv_id);
  return hit ? hit.gemini_url : state.config.gemini_base_url;
}

function setView(next) {
  view = next;
  document.querySelectorAll('.nav-btn').forEach(b => b.classList.toggle('active', b.dataset.view === next));
  const body = document.getElementById('layoutBody');
  body.classList.toggle('split', next === 'split');
  body.classList.toggle('focus', next === 'focus');

  ['dashboard','human','drive','settings','split-rail'].forEach(id => {
    const el = document.getElementById('view-' + id);
    if (el) el.classList.add('hidden');
  });
  if (next === 'split') {
    document.getElementById('view-split-rail').classList.remove('hidden');
  } else if (next !== 'focus') {
    document.getElementById('view-' + next)?.classList.remove('hidden');
  }
  if (next === 'settings' && state && !settingsDirty) hydrateSettingsForm(state.config);
  syncBrowserBoundsDeferred();
}

function syncBrowserBounds() {
  const slot = document.getElementById('browserHost');
  if (!slot) return;
  if (view === 'split' || view === 'focus') {
    const r = slot.getBoundingClientRect();
    sendIpc({
      type: 'layout_viewport',
      visible: r.width > 40 && r.height > 40,
      x: Math.round(r.left),
      y: Math.round(r.top),
      width: Math.max(0, Math.round(r.width)),
      height: Math.max(0, Math.round(r.height))
    });
  } else {
    sendIpc({ type: 'layout_viewport', visible: false, x: 0, y: 0, width: 0, height: 0 });
  }
}
function syncBrowserBoundsDeferred() {
  syncBrowserBounds();
  requestAnimationFrame(() => requestAnimationFrame(syncBrowserBounds));
}
window.addEventListener('resize', () => { if (view === 'split' || view === 'focus') syncBrowserBoundsDeferred(); });
if (typeof ResizeObserver !== 'undefined') {
  const bh = document.getElementById('browserHost');
  if (bh) new ResizeObserver(() => { if (view === 'split' || view === 'focus') syncBrowserBounds(); }).observe(bh);
}

function openLoginBrowser() {
  sendIpc({ type: 'focus', conv_id: '__login__' });
  setView('split');
}

function focusConv(cid) {
  selectedConvId = cid;
  sendIpc({ type: 'focus', conv_id: cid });
  if (view !== 'focus') setView('split');
  render();
}

function submitQuickTask() {
  const prompt = v('qPrompt');
  if (!prompt) { toast('请输入提示词'); return; }
  sendIpc({
    type: 'submit_subtask',
    title: v('qTitle') || undefined,
    prompt,
    task_mode: v('qMode'),
    drive_output: v('qDrive'),
    humanize_mode: v('qHuman'),
    typing_preset: v('qTyping'),
    keep_context: document.getElementById('qKeep').checked
  });
}

function runHumanPreview() {
  sendIpc({
    type: 'preview_humanize',
    prompt: v('hPrompt'),
    humanize_mode: v('hMode'),
    typing_preset: v('hPreset'),
    drive_output: v('hDrive')
  });
}

function hydrateSettingsForm(cfg) {
  document.getElementById('sConc').value = cfg.max_concurrency;
  document.getElementById('sCpm').value = cfg.typing_profile.base_cpm;
  document.getElementById('sTypo').value = cfg.typing_profile.typo_prob;
  document.getElementById('sMode').value = cfg.default_task_mode;
  document.getElementById('sDriveFolder').value = cfg.drive.folder_id || '';
  document.getElementById('sDriveThresh').value = cfg.drive.auto_threshold_chars;
  document.getElementById('sDriveProxy').value = cfg.drive.proxy || '';
  document.getElementById('sDriveBin').value = cfg.drive.gdrive_bin || 'gdrive';
  document.getElementById('sAutoDel').checked = cfg.default_auto_delete_on_collect;
  settingsHydrated = true;
}

function saveSettings() {
  const rawTypo = v('sTypo');
  const typoVal = rawTypo === '' ? 0.015 : Number(rawTypo);
  if (!Number.isFinite(typoVal) || typoVal < 0 || typoVal > 0.08) {
    toast('误触概率需在 0 ~ 0.08 之间');
    return;
  }
  sendIpc({
    type: 'update_config',
    patch: {
      max_concurrency: parseNumOr('sConc', 6),
      base_cpm: parseNumOr('sCpm', 300),
      typo_prob: typoVal,
      default_task_mode: v('sMode') || 'task',
      default_auto_delete_on_collect: document.getElementById('sAutoDel').checked,
      drive: {
        gdrive_bin: v('sDriveBin') || 'gdrive',
        proxy: v('sDriveProxy') || null,
        folder_id: v('sDriveFolder') || null,
        auto_threshold_chars: parseNumOr('sDriveThresh', 16000)
      }
    }
  });
}

function ringSvg(pct, color, label) {
  const r = 19, c = 2 * Math.PI * r, off = c * (1 - Math.max(0, Math.min(1, pct)));
  return `<svg width="48" height="48" viewBox="0 0 48 48">
    <circle cx="24" cy="24" r="${r}" fill="none" stroke="rgba(148,163,184,0.18)" stroke-width="4.5"/>
    <circle cx="24" cy="24" r="${r}" fill="none" stroke="${color}" stroke-width="4.5" stroke-linecap="round"
      stroke-dasharray="${c.toFixed(1)}" stroke-dashoffset="${off.toFixed(1)}" transform="rotate(-90 24 24)"/>
    <text x="24" y="27" text-anchor="middle" fill="#e6eefc" font-size="10" font-family="monospace">${esc(label)}</text>
  </svg>`;
}

function stateBadge(s) {
  if (s === 'deleted') return '<span class="badge ok">已回收并删远端</span>';
  if (s === 'collected') return '<span class="badge ok">已回收</span>';
  if (s === 'kept_active') return '<span class="badge keep">保留上下文</span>';
  if (['launching','switching_mode','typing','waiting_response','collecting','deleting_remote'].includes(s))
    return `<span class="badge run">${esc(s)}</span>`;
  if (['login_required','challenge_required','rate_limited'].includes(s))
    return `<span class="badge warn">${esc(s)}</span>`;
  if (['failed','crashed'].includes(s))
    return `<span class="badge err">${esc(s)}</span>`;
  return `<span class="badge">${esc(s)}</span>`;
}

function renderDag() {
  const svg = document.getElementById('dagSvg');
  if (!state) return;
  const allConvs = state.conversations || [];
  const convs = allConvs.slice(-8);
  let out = `
    <defs>
      <linearGradient id="edgeGrad" x1="0" y1="0" x2="1" y2="0">
        <stop offset="0%" stop-color="#38bdf8"/><stop offset="100%" stop-color="#a78bfa"/>
      </linearGradient>
    </defs>
    <g>
      <rect x="24" y="96" width="132" height="68" rx="12" fill="#0e192d" stroke="#38bdf8" stroke-width="1.6"/>
      <text x="90" y="124" text-anchor="middle" fill="#e6eefc" font-size="12" font-weight="700">Agent 调度核</text>
      <text x="90" y="144" text-anchor="middle" fill="#7dd3fc" font-size="10" font-family="monospace">MCP · 子任务拆分</text>
    </g>
    <g>
      <rect x="756" y="96" width="140" height="68" rx="12" fill="#0e192d" stroke="#34d399" stroke-width="1.6"/>
      <text x="826" y="124" text-anchor="middle" fill="#e6eefc" font-size="12" font-weight="700">本地/谷歌云成果仓</text>
      <text x="826" y="144" text-anchor="middle" fill="#6ee7b7" font-size="10" font-family="monospace">SHA256 · gdrive</text>
    </g>`;

  if (convs.length === 0) {
    out += `<path d="M156 130 C 350 130, 560 130, 756 130" stroke="url(#edgeGrad)" stroke-width="1.5" stroke-dasharray="6 5" fill="none"/>
      <rect x="360" y="102" width="200" height="56" rx="10" fill="#101b30" stroke="rgba(148,163,184,0.35)"/>
      <text x="460" y="135" text-anchor="middle" fill="#8ea3c4" font-size="12">等待 Agent 派发并行子任务</text>`;
    svg.innerHTML = out;
    return;
  }

  // Assign topological column depth based on depends_on within visible slice.
  const byKey = new Map();
  convs.forEach((c, i) => { byKey.set(c.subtask_id, i); byKey.set(c.conv_id, i); });
  const depth = convs.map(() => 0);
  for (let pass = 0; pass < convs.length; pass++) {
    convs.forEach((c, i) => {
      (c.depends_on || []).forEach(d => {
        if (byKey.has(d)) depth[i] = Math.max(depth[i], depth[byKey.get(d)] + 1);
      });
    });
  }
  const maxDepth = Math.max(0, ...depth);
  const cols = new Map();
  convs.forEach((c, i) => {
    const d = depth[i];
    if (!cols.has(d)) cols.set(d, []);
    cols.get(d).push(i);
  });
  const coords = new Array(convs.length);
  const xSpan = 500;
  const colCount = maxDepth + 1;
  const boxW = Math.max(150, Math.min(270, Math.floor((xSpan - (colCount - 1) * 34) / colCount)));
  cols.forEach((indices, d) => {
    const cx = colCount === 1 ? 456 : Math.round(206 + boxW / 2 + d * ((xSpan - boxW) / Math.max(1, colCount - 1)));
    const gap = 224 / Math.max(1, indices.length);
    indices.forEach((idx, row) => {
      coords[idx] = { cx, cy: Math.round(24 + gap * row + gap / 2), w: boxW };
    });
  });

  convs.forEach((c, i) => {
    const p = coords[i];
    const stroke = c.state === 'kept_active' ? '#a78bfa' : (c.state === 'deleted' || c.state === 'collected') ? '#34d399' : (c.state === 'failed' ? '#fb7185' : '#38bdf8');
    const deps = (c.depends_on || []).filter(d => byKey.has(d));
    if (deps.length === 0) {
      out += `<path d="M156 130 C 185 130, ${p.cx - p.w/2 - 22} ${p.cy}, ${p.cx - p.w/2} ${p.cy}" stroke="${stroke}" stroke-opacity="0.7" stroke-width="1.5" fill="none"/>`;
    } else {
      deps.forEach(d => {
        const up = coords[byKey.get(d)];
        out += `<path d="M${up.cx + up.w/2} ${up.cy} C ${(up.cx + up.w/2 + p.cx - p.w/2)/2} ${up.cy}, ${(up.cx + up.w/2 + p.cx - p.w/2)/2} ${p.cy}, ${p.cx - p.w/2} ${p.cy}" stroke="#fbbf24" stroke-opacity="0.75" stroke-width="1.6" fill="none"/>`;
      });
    }
    const hasDownstream = convs.some(other => (other.depends_on || []).some(d => d === c.subtask_id || d === c.conv_id));
    if (!hasDownstream) {
      out += `<path d="M${p.cx + p.w/2} ${p.cy} C ${p.cx + p.w/2 + 24} ${p.cy}, 710 130, 756 130" stroke="${c.drive_artifact ? '#fbbf24' : stroke}" stroke-opacity="0.65" stroke-width="1.5" stroke-dasharray="${c.deleted_remote ? 'none' : '4 4'}" fill="none"/>`;
    }
  });
  convs.forEach((c, i) => {
    const p = coords[i];
    const stroke = c.state === 'kept_active' ? '#a78bfa' : (c.state === 'deleted' || c.state === 'collected') ? '#34d399' : (c.state === 'failed' ? '#fb7185' : '#38bdf8');
    const maxChars = Math.max(8, Math.floor((p.w - 78) / 8));
    out += `<g class="dag-node" data-action="focus" data-conv="${esc(c.conv_id)}" style="cursor:pointer">
      <rect x="${p.cx - p.w/2}" y="${p.cy - 17}" width="${p.w}" height="34" rx="8" fill="#111d32" stroke="${stroke}" stroke-width="1.4"/>
      <circle cx="${p.cx - p.w/2 + 14}" cy="${p.cy}" r="4.5" fill="${stroke}"/>
      <text x="${p.cx - p.w/2 + 25}" y="${p.cy + 4}" fill="#e6eefc" font-size="11">${esc((c.title || c.conv_id).slice(0, maxChars))}</text>
      <text x="${p.cx + p.w/2 - 10}" y="${p.cy + 4}" text-anchor="end" fill="#8ea3c4" font-size="9" font-family="monospace">${c.keep_context ? 'KEEP' : (c.deleted_remote ? 'DEL' : esc(c.task_mode))}</text>
    </g>`;
  });
  if (allConvs.length > convs.length) {
    out += `<text x="456" y="252" text-anchor="middle" fill="#8ea3c4" font-size="10">显示最近 ${convs.length} / 共 ${allConvs.length} 个对话</text>`;
  }
  svg.innerHTML = out;
}

function renderWaveAndBezier(tel) {
  const waveSvg = document.getElementById('waveSvg');
  const bezSvg = document.getElementById('bezierSvg');
  if (!tel) return;
  const ds = tel.delay_samples_ms || [];
  document.getElementById('waveMeta').textContent = `${tel.total_chars}ch · ${(tel.estimated_duration_ms/1000).toFixed(1)}s · IME:${tel.ime_chunks} · 纠错:${tel.typo_corrections}`;
  if (ds.length > 0) {
    const maxV = Math.max(100, ...ds);
    const barW = 380 / ds.length;
    let bars = '';
    ds.forEach((val, i) => {
      const h = Math.max(4, (val / maxV) * 130);
      const x = 20 + i * barW;
      const color = val > maxV * 0.65 ? '#fbbf24' : '#38bdf8';
      bars += `<rect x="${x.toFixed(1)}" y="${(148 - h).toFixed(1)}" width="${Math.max(2, barW - 1).toFixed(1)}" height="${h.toFixed(1)}" rx="1.5" fill="${color}" fill-opacity="0.82"/>`;
    });
    waveSvg.innerHTML = `<line x1="20" y1="148" x2="400" y2="148" stroke="rgba(148,163,184,0.3)"/>${bars}`;
  } else {
    waveSvg.innerHTML = '';
  }

  const pts = tel.pointer_path || [];
  document.getElementById('bezierMeta').textContent = `${pts.length} 采样点`;
  if (pts.length > 1) {
    const d = pts.map((p, i) => `${i===0?'M':'L'} ${(20 + p[0]*380).toFixed(1)} ${(16 + p[1]*138).toFixed(1)}`).join(' ');
    const s = pts[0], e = pts[pts.length - 1];
    bezSvg.innerHTML = `
      <rect x="20" y="16" width="380" height="138" rx="6" fill="none" stroke="rgba(148,163,184,0.16)" stroke-dasharray="4 4"/>
      <path d="${d}" stroke="#a78bfa" stroke-width="2.2" fill="none"/>
      <circle cx="${(20+s[0]*380).toFixed(1)}" cy="${(16+s[1]*138).toFixed(1)}" r="4.5" fill="#38bdf8"/>
      <circle cx="${(20+e[0]*380).toFixed(1)}" cy="${(16+e[1]*138).toFixed(1)}" r="5" fill="#34d399"/>`;
  } else {
    bezSvg.innerHTML = '';
  }
}

function renderConvCard(c, compact) {
  const shortUrl = (c.gemini_url || '').replace('https://', '');
  const canFollowup = c.state === 'kept_active' && !c.deleted_remote;
  return `<div class="conv-card ${c.conv_id === selectedConvId ? 'selected' : ''}">
    <div class="conv-row">
      <div style="font-weight:600">${esc(c.title)}</div>
      <div style="display:flex;gap:5px">${stateBadge(c.state)} ${c.keep_context ? '<span class="badge keep">KEEP</span>' : ''}</div>
    </div>
    <div class="mono muted" style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${esc(shortUrl)}</div>
    <div class="conv-row" style="gap:5px">
      <button class="btn sm" data-action="focus" data-conv="${esc(c.conv_id)}">打开内置页</button>
      <button class="btn sm" data-action="copy" data-text="${esc(c.gemini_url)}">复制链接</button>
      <button class="btn sm" data-action="collect" data-conv="${esc(c.conv_id)}">采集</button>
      <button class="btn sm" data-action="policy" data-conv="${esc(c.conv_id)}" data-keep="${!c.keep_context}">${c.keep_context ? '转为可删' : '保留上下文'}</button>
      <button class="btn sm danger" data-action="delete" data-conv="${esc(c.conv_id)}">删除远端</button>
    </div>
    ${!compact && canFollowup ? `<div style="display:flex;gap:6px"><input placeholder="输入追问内容（复用当前对话上下文）..." id="fu-${esc(c.conv_id)}"/><button class="btn sm primary" data-action="followup" data-conv="${esc(c.conv_id)}">追问</button></div>` : ''}
    ${!compact && c.latest_response ? `<div class="pre" style="max-height:84px">${esc(c.latest_response.slice(0, 320))}</div>` : ''}
    ${c.drive_artifact ? `<div class="muted mono">☁ 已收回: ${esc(c.drive_artifact.name)} (${c.drive_artifact.size_bytes}B)</div>` : ''}
    ${c.delete_error ? `<div class="muted" style="color:#fbbf24">删远端失败: ${esc(c.delete_error)}</div>` : ''}
    ${c.error ? `<div class="muted" style="color:#fda4af">${esc(c.error)}</div>` : ''}
  </div>`;
}

function render() {
  if (!state) return;
  document.getElementById('bridgeInfo').textContent = `${state.bridge_url} · ${state.driver_kind}`;
  const dot = document.getElementById('loginDot');
  dot.className = 'dot ' + (state.logged_in ? 'ok' : 'warn');
  document.getElementById('loginText').textContent = state.logged_in ? '已登录' : '待登录';
  document.getElementById('activeUrlChip').textContent = currentActiveUrl();

  const db = document.getElementById('driveStatusBadge');
  if (state.drive_cli_authenticated) {
    db.textContent = 'gdrive 已登录';
    db.className = 'badge ok';
  } else if (state.drive_cli_installed && state.webview2_drive_fallback) {
    db.textContent = 'gdrive 未登录 (WebView2 兜底)';
    db.className = 'badge warn';
  } else if (state.webview2_drive_fallback) {
    db.textContent = 'Drive: WebView2 兜底';
    db.className = 'badge warn';
  } else {
    db.textContent = 'gdrive 不可用';
    db.className = 'badge warn';
  }

  const kpi = [
    [ringSvg(state.live_slots_used / Math.max(1, state.max_concurrency), '#38bdf8', `${state.live_slots_used}/${state.max_concurrency}`), `${state.live_slots_used}/${state.max_concurrency}`, `活跃并行槽位 · 排队 ${state.queued_conversations}`],
    [ringSvg(state.total_conversations ? state.deleted_conversations / state.total_conversations : 0, '#34d399', `${state.deleted_conversations}`), `${state.deleted_conversations}`, '防崩已删远端 · SHA256 已落盘'],
    [ringSvg(state.total_conversations ? state.kept_conversations / state.total_conversations : 0, '#a78bfa', `${state.kept_conversations}`), `${state.kept_conversations}`, '保留上下文 · 可继续追问'],
    [ringSvg(state.total_conversations ? state.failed_conversations / state.total_conversations : 0, '#fb7185', `${state.failed_conversations}`), `${state.failed_conversations}`, '失败/中断 · 支持重探恢复']
  ];
  document.getElementById('kpiGrid').innerHTML = kpi.map(([svg, val, lbl]) =>
    `<div class="kpi-card">${svg}<div><div class="kpi-val">${esc(val)}</div><div class="kpi-lbl">${esc(lbl)}</div></div></div>`
  ).join('');

  renderDag();
  document.getElementById('poolCount').textContent = `${state.conversations.length} 个对话`;

  const convSig = JSON.stringify(state.conversations.map(c => [c.conv_id, c.state, c.updated_at, c.keep_context, c.deleted_remote, c.delete_error, c.error, c.gemini_url, c.conv_id === selectedConvId]));
  if (convSig !== lastConvSig) {
    lastConvSig = convSig;
    const rev = state.conversations.slice().reverse();
    document.getElementById('convList').innerHTML = rev.map(c => renderConvCard(c, false)).join('') ||
      '<div class="muted">暂无对话。可通过 MCP 工具、CLI 或上方表单派发子任务。</div>';
    document.getElementById('splitConvList').innerHTML = rev.map(c => renderConvCard(c, true)).join('') || '<div class="muted">暂无对话</div>';
  }

  const focusOpts = state.conversations.map(c => [c.conv_id, c.title, c.state]);
  const focusSig = JSON.stringify(focusOpts) + '|' + (state.active_conv_id || '');
  if (focusSig !== lastFocusOptsSig) {
    lastFocusOptsSig = focusSig;
    const sel = document.getElementById('focusConvSelect');
    if (sel) {
      sel.innerHTML = `<option value="__login__" ${(!state.active_conv_id || state.active_conv_id === '__login__') ? 'selected' : ''}>登录首页 (Gemini)</option>` +
        focusOpts.map(([id, title, st]) => `<option value="${esc(id)}" ${state.active_conv_id === id ? 'selected' : ''}>${esc((title || id).slice(0, 18))} [${esc(st)}]</option>`).join('');
    }
  }

  const logs = state.events.slice(-60).reverse();
  const logSig = logs.length ? `${logs[0].id}:${logs.length}` : '0';
  if (logSig !== lastLogSig) {
    lastLogSig = logSig;
    document.getElementById('logList').innerHTML = logs.map(e =>
      `<div class="log-row ${esc(e.level)}"><span class="muted">${esc((e.timestamp||'').slice(11,19))}</span><span style="color:#7dd3fc">[${esc(e.source)}]</span><span>${esc(e.message)}</span></div>`
    ).join('');
  }

  if (!settingsHydrated) hydrateSettingsForm(state.config);

  const probeInfo = state.last_probe
    ? JSON.stringify({ logged_in: state.last_probe.logged_in, login_wall: state.last_probe.login_wall, input_found: state.last_probe.input_found, send_found: state.last_probe.send_found, mode_button_found: state.last_probe.mode_button_found, matched_selectors: state.last_probe.matched_selectors, note: state.last_probe.diagnostic_note }, null, 2)
    : '尚未执行 DOM 探测。';
  document.getElementById('diagBox').textContent = `gdrive: ${state.drive_version || 'unavailable'}\n${probeInfo}`;

  document.getElementById('mcpSnippet').textContent =
`# 1. MCP 配置片段 (mcp_config.json):
{
  "mcpServers": {
    "gemini-web": {
      "command": "gemini-web-mcp.exe",
      "args": ["mcp"]
    }
  }
}

# 2. 本地 Skill 调用命令:
gemini-web-mcp.exe cli status
gemini-web-mcp.exe cli submit --prompt "整理架构对比" --mode task --model auto_high --skill clean-coder --wait --timeout 240
gemini-web-mcp.exe cli skills list
gemini-web-mcp.exe cli skills create --name "my-skill" --description "规则说明" --instructions "..."
gemini-web-mcp.exe cli web-mcp list
gemini-web-mcp.exe cli web-mcp add --url "https://example.com/mcp" --name "my-mcp"
gemini-web-mcp.exe cli batch --file subtasks.json --wait
gemini-web-mcp.exe cli send <conv_id> --prompt "继续展开第三点" --wait
gemini-web-mcp.exe cli policy <conv_id> --keep false
gemini-web-mcp.exe cli delete <conv_id>
gemini-web-mcp.exe cli drive-collect --tag GWM-subtask_1 --format md
gemini-web-mcp.exe cli install-skill`;

  const lastTel = state.conversations.slice().reverse().find(c => c.typing_telemetry)?.typing_telemetry;
  if (lastTel && !window._previewTel) renderWaveAndBezier(lastTel);
}

// Delegated click handler avoids inline JS attribute injection on dynamic IDs/URLs.
document.addEventListener('click', ev => {
  const el = ev.target.closest('[data-action]');
  if (!el) return;
  const act = el.dataset.action;
  if (act === 'focus') focusConv(el.dataset.conv);
  else if (act === 'copy') copyText(el.dataset.text || '');
  else if (act === 'collect') sendIpc({ type: 'collect', conv_id: el.dataset.conv });
  else if (act === 'policy') sendIpc({ type: 'policy', conv_id: el.dataset.conv, keep_context: el.dataset.keep === 'true' });
  else if (act === 'delete') sendIpc({ type: 'delete', conv_id: el.dataset.conv });
  else if (act === 'followup') {
    const inp = document.getElementById('fu-' + el.dataset.conv);
    const prompt = (inp?.value || '').trim();
    if (!prompt) { toast('请输入追问内容'); return; }
    sendIpc({ type: 'followup', conv_id: el.dataset.conv, prompt });
    inp.value = '';
  } else if (act === 'drive_collect') {
    sendIpc({ type: 'drive_collect', file_id: el.dataset.fid, export_format: v('dFormat') });
  }
});

['sConc','sCpm','sTypo','sMode','sDriveFolder','sDriveThresh','sDriveProxy','sDriveBin','sAutoDel'].forEach(id => {
  const el = document.getElementById(id);
  if (el) el.addEventListener('input', () => { settingsDirty = true; });
  if (el) el.addEventListener('change', () => { settingsDirty = true; });
});
document.getElementById('btnNavBack')?.addEventListener('click', () => sendIpc({ type: 'nav_back' }));
document.getElementById('btnNavReload')?.addEventListener('click', () => sendIpc({ type: 'nav_reload' }));
document.getElementById('btnFocusLogin')?.addEventListener('click', () => {
  sendIpc({ type: 'focus', conv_id: '__login__' });
  sendIpc({ type: 'nav_home' });
});
document.getElementById('btnCopyActiveUrl')?.addEventListener('click', () => copyText(currentActiveUrl()));
document.getElementById('btnProbeBar')?.addEventListener('click', () => sendIpc({ type: 'probe' }));
document.getElementById('btnBackDash')?.addEventListener('click', () => setView('dashboard'));
document.getElementById('focusConvSelect')?.addEventListener('change', e => focusConv(e.target.value));

window.__gwmUpdate = function(snap) { state = snap; render(); };
window.__gwmSubmitResult = function(ok, msg) {
  toast(msg);
  if (ok) document.getElementById('qPrompt').value = '';
};
window.__gwmConfigSaved = function(msg) {
  if (String(msg).startsWith('配置已保存')) {
    settingsDirty = false;
    if (state) hydrateSettingsForm(state.config);
  }
  toast(msg);
};
window.__gwmPreview = function(data) {
  window._previewTel = data.typing_telemetry;
  document.getElementById('hOutput').textContent =
    data.humanized.output + '\n\n[变更] ' + (data.humanized.changes_applied.join(' / ') || '无');
  renderWaveAndBezier(data.typing_telemetry);
};
window.__gwmDriveList = function(items) {
  document.getElementById('driveList').innerHTML = (items || []).map(f =>
    `<div class="conv-card"><div class="conv-row"><b>${esc(f.name)}</b><span class="muted mono">${esc(f.id)}</span></div>
     <div class="conv-row"><span class="muted">${esc(f.mime_type)}</span>
     <button class="btn sm primary" data-action="drive_collect" data-fid="${esc(f.id)}">下载/导出</button></div></div>`
  ).join('') || '<div class="muted">未找到匹配的云盘文件。</div>';
};
window.__gwmDriveCollected = function(payload) {
  document.getElementById('drivePreview').textContent =
    `本地路径: ${payload.artifact.local_path}\nSHA256: ${payload.artifact.sha256}\n大小: ${payload.artifact.size_bytes} bytes\n\n${payload.preview}`;
  toast('云盘成果已收回');
};
window.__gwmToast = function(msg) { toast(msg); };

setInterval(() => sendIpc({ type: 'refresh' }), 2000);
sendIpc({ type: 'refresh' });
</script>
</body>
</html>
"##;

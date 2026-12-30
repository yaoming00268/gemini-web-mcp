use crate::config::SelectorOverrides;
use crate::models::TaskMode;
use crate::typing::TypingStep;
use serde_json::json;

/// Safely serialize any string as a JS literal via serde_json.
fn js_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

fn selector_arrays_js(overrides: &SelectorOverrides) -> String {
    let inputs = json!(overrides.input_box);
    let sends = json!(overrides.send_button);
    let stops = json!(overrides.stop_button);
    let resps = json!(overrides.response_container);
    let modes = json!(overrides.mode_button);
    let new_chats = json!(overrides.new_chat_button);
    format!(
        r#"const OV = {{
  input: {inputs},
  send: {sends},
  stop: {stops},
  resp: {resps},
  mode: {modes},
  newChat: {new_chats}
}};"#
    )
}

/// Shared DOM finder helpers embedded inside each self-contained IIFE so nothing
/// leaks onto `window` (avoids leaving obvious automation globals on gemini.google.com).
const COMMON_HELPERS: &str = r#"
function isVisible(el) {
  if (!el) return false;
  const r = el.getBoundingClientRect();
  if (r.width < 4 || r.height < 4) return false;
  const st = window.getComputedStyle(el);
  return st.visibility !== 'hidden' && st.display !== 'none' && st.opacity !== '0';
}
function isNotHidden(el) {
  if (!el) return false;
  const st = window.getComputedStyle(el);
  return st.display !== 'none' && st.visibility !== 'hidden';
}
function queryAllDeep(sel, root = document) {
  const out = [];
  const seen = new Set();
  const stack = [root];
  while (stack.length > 0) {
    const cur = stack.pop();
    if (!cur || !cur.querySelectorAll) continue;
    try {
      for (const n of cur.querySelectorAll(sel)) {
        if (!seen.has(n)) {
          seen.add(n);
          out.push(n);
        }
      }
    } catch (_) {}
    try {
      for (const el of cur.querySelectorAll('*')) {
        if (el.shadowRoot) stack.push(el.shadowRoot);
      }
    } catch (_) {}
  }
  return out;
}
function firstMatch(selectors, allowHiddenFallback = false) {
  for (const sel of selectors) {
    try {
      const nodes = queryAllDeep(sel);
      for (const n of nodes) {
        if (isVisible(n)) return { el: n, selector: sel };
      }
    } catch (_) {}
  }
  if (allowHiddenFallback) {
    for (const sel of selectors) {
      try {
        const nodes = queryAllDeep(sel);
        for (const n of nodes) {
          if (isNotHidden(n)) return { el: n, selector: sel + ':hidden-tab' };
        }
      } catch (_) {}
    }
  }
  return null;
}
function findInput() {
  const sels = [
    ...OV.input,
    'div.ql-editor[contenteditable="true"]',
    'rich-textarea [contenteditable="true"]',
    '[contenteditable="true"][role="textbox"]',
    'textarea[aria-label*="prompt" i]',
    'textarea[aria-label*="提示"]',
    'textarea[aria-label*="输入"]',
    'textarea'
  ];
  return firstMatch(sels, true);
}
function readComposerText(el) {
  if (!el) return '';
  return (el.tagName === 'TEXTAREA' || el.tagName === 'INPUT') ? (el.value || '') : (el.innerText || el.textContent || '');
}
function clickMouse(el) {
  if (!el) return;
  const r = el.getBoundingClientRect();
  const cx = r.left + r.width / 2;
  const cy = r.top + r.height / 2;
  try { el.scrollIntoView({ block: 'center', behavior: 'instant' }); } catch (_) {}
  try { el.focus && el.focus(); } catch (_) {}
  try {
    el.dispatchEvent(new PointerEvent('pointerover', { bubbles: true, cancelable: true, clientX: cx, clientY: cy, pointerType: 'mouse' }));
    el.dispatchEvent(new MouseEvent('mouseover', { bubbles: true, cancelable: true, clientX: cx, clientY: cy }));
    el.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, cancelable: true, clientX: cx, clientY: cy, button: 0, pointerType: 'mouse' }));
    el.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, cancelable: true, clientX: cx, clientY: cy, button: 0 }));
    el.dispatchEvent(new PointerEvent('pointerup', { bubbles: true, cancelable: true, clientX: cx, clientY: cy, button: 0, pointerType: 'mouse' }));
    el.dispatchEvent(new MouseEvent('mouseup', { bubbles: true, cancelable: true, clientX: cx, clientY: cy, button: 0 }));
  } catch (_) {}
  el.click();
}
function findSendBtn() {
  const sels = [
    ...OV.send,
    'button.send-button',
    'button.submit-button',
    'button[aria-label*="Send" i]',
    'button[aria-label*="发送"]',
    'button[aria-label*="Submit" i]',
    'button[aria-label*="提交"]',
    'button[aria-label*="Run" i]',
    'button[aria-label*="Start" i]',
    'button[aria-label*="开始"]',
    'button[aria-label*="运行"]',
    'button[aria-label*="执行"]',
    'button[data-test-id*="send" i]',
    'button[data-test-id*="submit" i]'
  ];
  function isNonSendAction(el) {
    if (!el || el.closest('model-response, user-query, nav, aside, bard-sidenav, header, a[href*="/app/"], [data-test-id*="conversation"]')) return true;
    const lbl = ((el.getAttribute('aria-label') || '') + ' ' + (el.innerText || '')).trim().toLowerCase();
    return lbl.includes('feedback') || lbl.includes('反馈')
      || lbl.includes('send to ') || lbl.includes('发送到') || lbl.includes('发送至')
      || lbl.includes('start new') || lbl.includes('开始新') || lbl.includes('new chat');
  }
  for (const sel of sels) {
    try {
      const nodes = queryAllDeep(sel);
      for (const n of nodes) {
        if (isVisible(n) && !isNonSendAction(n)) return { el: n, selector: sel };
      }
    } catch (_) {}
  }
  const btns = queryAllDeep('button');
  for (const b of btns) {
    if (!isVisible(b) || isNonSendAction(b)) continue;
    const label = ((b.getAttribute('aria-label') || '') + ' ' + (b.innerText || '')).trim().toLowerCase();
    if (
      label.includes('send') || label.includes('发送')
      || label.includes('submit') || label.includes('提交')
      || /^(?:run|start|开始|运行|执行)$/.test(label)
    ) {
      return { el: b, selector: 'text-fallback:send' };
    }
  }
  // Hidden WebView2 tab fallback (put_IsVisible(false) may report zero rect / paused opacity).
  for (const sel of sels) {
    try {
      const nodes = queryAllDeep(sel);
      for (const n of nodes) {
        if (isNotHidden(n) && !isNonSendAction(n)) return { el: n, selector: sel + ':hidden-tab' };
      }
    } catch (_) {}
  }
  return null;
}
function findSignInControl() {
  const exactLabels = new Set([
    'sign in', 'log in', 'sign in to gemini',
    '登录', '登入', '登录账号', '登录 google', '立即登录'
  ]);
  const nodes = document.querySelectorAll('a, button, [role="button"], [role="link"]');
  for (const el of nodes) {
    if (!isVisible(el) || el.closest('model-response, user-query, [data-test-id*="conversation"]')) continue;
    const selfHref = String(el.getAttribute('href') || '');
    if (/\/app\/[a-zA-Z0-9_-]{6,}(?:[/?#]|$)/.test(selfHref) || el.closest('a[href*="/app/"]')) continue;
    if (/accounts\.google\.com\/(?:ServiceLogin|v3\/signin|signin|InteractiveLogin)/i.test(selfHref)) {
      return {
        el,
        selector: 'href:accounts-signin',
        text: (el.innerText || el.getAttribute('aria-label') || '').trim().slice(0, 48)
      };
    }
    const inner = String(el.innerText || '').trim().replace(/\s+/g, ' ').toLowerCase();
    const aria = String(el.getAttribute('aria-label') || '').trim().replace(/\s+/g, ' ').toLowerCase();
    if (exactLabels.has(inner) || exactLabels.has(aria)) {
      return { el, selector: 'text:sign-in', text: (inner || aria).slice(0, 48) };
    }
  }
  return null;
}
function findGuestBanner() {
  const nodes = document.querySelectorAll('nav *, aside *, bard-sidenav *, header *, [role="banner"] *, [role="complementary"] *, [role="dialog"] *, .guest-banner, .signin-banner');
  let best = null;
  for (const el of nodes) {
    if (el.children.length > 2 || !isVisible(el) || el.closest('model-response, user-query, a[href*="/app/"], [data-test-id*="conversation"]')) continue;
    const t = String(el.innerText || '').trim().replace(/\s+/g, ' ').toLowerCase();
    if (!t || t.length > 96) continue;
    if (
      t.includes('sign in to save')
      || t.includes('sign in to continue')
      || t.includes('登录即可保存活动记录')
      || t.includes('登录后即可保存')
    ) {
      if (!best || t.length < best.text.length) {
        best = { el, selector: 'guest-banner', text: t };
      }
    }
  }
  return best ? { el: best.el, selector: best.selector, text: best.text.slice(0, 64) } : null;
}
function findAccountControl() {
  // Intentionally avoid generic `a.gb_B[aria-label]` because signed-out Google OneBar
  // uses `gb_*` classes for non-account controls such as the Google Apps launcher.
  const sels = [
    'a[href*="SignOutOptions" i]',
    'a[href*="accounts.google.com/Logout" i]',
    'a[href*="accounts.google.com/SignOut" i]',
    'a[aria-label*="Google Account" i]',
    'button[aria-label*="Google Account" i]',
    'a[aria-label*="Google 账号"]',
    'button[aria-label*="Google 账号"]',
    'a[aria-label*="Google 帐户"]',
    'button[aria-label*="Google 帐户"]',
    'a[aria-label*="Google 账户"]',
    'button[aria-label*="Google 账户"]',
    '[data-ogsr-up] a[href*="SignOutOptions" i]',
    'button[data-test-id*="account" i]',
    'button[data-test-id*="profile" i]',
    'a[data-test-id*="account" i]',
    'img[src*="googleusercontent.com/a/"]'
  ];
  for (const sel of sels) {
    try {
      const nodes = document.querySelectorAll(sel);
      for (const n of nodes) {
        if (!isVisible(n) || n.closest('model-response, user-query, a[href*="/app/"], [data-test-id*="conversation"]')) continue;
        const href = String(n.getAttribute('href') || '');
        if (/ServiceLogin|\/signin|InteractiveLogin/i.test(href)) continue;
        const lbl = ((n.getAttribute('aria-label') || '') + ' ' + (n.innerText || '')).toLowerCase();
        if (
          lbl.includes('sign in') || lbl.includes('log in') || lbl.includes('登录') || lbl.includes('登入')
          || lbl.includes('google apps') || lbl.includes('google 应用')
        ) continue;
        return { el: n, selector: sel, text: (n.getAttribute('aria-label') || n.innerText || '').trim().slice(0, 48) };
      }
    } catch (_) {}
  }
  return null;
}
function findStopBtn() {
  const sels = [
    ...OV.stop,
    'button.stop-button',
    'button[data-test-id*="stop" i]',
    'button[aria-label*="Stop generating" i]',
    'button[aria-label*="Stop task" i]',
    'button[aria-label*="Stop" i]',
    'button[aria-label*="停止生成"]',
    'button[aria-label*="停止任务"]',
    'button[aria-label*="停止"]',
    'button[aria-label*="Cancel" i]',
    'button[mattooltip*="Stop" i]',
    'button[mattooltip*="停止"]'
  ];
  const isUnrelatedStop = el => {
    if (!el) return true;
    if (el.closest('nav, aside, bard-sidenav, [role="dialog"]')) return true;
    if (el.disabled || el.getAttribute('aria-disabled') === 'true') return true;
    return false;
  };
  for (const sel of sels) {
    try {
      for (const n of queryAllDeep(sel)) {
        if (isVisible(n) && !isUnrelatedStop(n)) return { el: n, selector: sel };
      }
    } catch (_) {}
  }
  // Hidden WebView2 tab fallback (put_IsVisible(false) may suppress getBoundingClientRect/opacity).
  for (const sel of sels) {
    try {
      for (const n of queryAllDeep(sel)) {
        if (isNotHidden(n) && !isUnrelatedStop(n)) return { el: n, selector: sel + ':hidden-tab' };
      }
    } catch (_) {}
  }
  return null;
}
function findModeBtn() {
  const primary = [
    ...OV.mode,
    'button[data-test-id*="bard-mode" i]',
    'button[aria-label*="mode" i]',
    'button[aria-label*="model" i]',
    'button[aria-label*="模式"]',
    'button[aria-label*="模型"]'
  ];
  const isUploadBtn = el => {
    const lbl = ((el.getAttribute('aria-label') || '') + ' ' + (el.innerText || '')).toLowerCase();
    return lbl.includes('上传') || lbl.includes('upload') || lbl.includes('add file');
  };
  for (const sel of primary) {
    try {
      for (const n of queryAllDeep(sel)) {
        if (isVisible(n) && !isUploadBtn(n)) return { el: n, selector: sel };
      }
    } catch (_) {}
  }
  const fallback = ['button[aria-label*="Tools" i]', 'button[aria-label*="工具"]'];
  for (const sel of fallback) {
    try {
      for (const n of queryAllDeep(sel)) {
        if (isVisible(n) && !isUploadBtn(n)) return { el: n, selector: sel };
      }
    } catch (_) {}
  }
  // Hidden WebView2 tab fallback.
  for (const sel of primary) {
    try {
      for (const n of queryAllDeep(sel)) {
        if (isNotHidden(n) && !isUploadBtn(n)) return { el: n, selector: sel + ':hidden-tab' };
      }
    } catch (_) {}
  }
  for (const sel of fallback) {
    try {
      for (const n of queryAllDeep(sel)) {
        if (isNotHidden(n) && !isUploadBtn(n)) return { el: n, selector: sel + ':hidden-tab' };
      }
    } catch (_) {}
  }
  return null;
}
function findResponses() {
  const sels = [
    ...OV.resp,
    'model-response message-content',
    'model-response .markdown',
    '[data-message-author-role="model"]',
    'response-container .markdown',
    'message-content .markdown',
    '.model-response-text',
    'model-response structured-content-container',
    'model-response response-container',
    'model-response',
    'response-container',
    '[data-test-id*="model-response" i]',
    '[data-test-id*="task-response" i]',
    '[data-test-id*="agent-response" i]'
  ];
  const hasRichContent = n => {
    if (!n) return false;
    if (((n.innerText || n.textContent || '').trim().length) > 0) return true;
    try {
      return !!(n.querySelector && n.querySelector('code-block, pre, code, .cm-content, [data-test-id*="artifact" i], immersive-entry-chip'));
    } catch (_) {
      return false;
    }
  };
  for (const sel of sels) {
    try {
      const all = queryAllDeep(sel);
      const vis = all.filter(n => isVisible(n) && hasRichContent(n));
      if (vis.length > 0) return { nodes: vis, selector: sel };
      // Background/hidden WebView2 tabs may pause opacity/layout transitions while DOM text is populated.
      const nonEmpty = all.filter(n => isNotHidden(n) && hasRichContent(n));
      if (nonEmpty.length > 0) return { nodes: nonEmpty, selector: sel + ':hidden-tab' };
    } catch (_) {}
  }
  return { nodes: [], selector: null };
}
function extractRemoteId(url) {
  const m = String(url || '').match(/\/(?:app|agent|tasks?|gem|canvas)\/([a-zA-Z0-9_-]{6,})(?:[/?#]|$)/);
  return m ? m[1] : null;
}
function escapeRegex(s) {
  return String(s).replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}
function matchesRemoteChatHref(href, remoteId) {
  if (!href || !remoteId) return false;
  const re = new RegExp('/(?:app|agent|tasks?)/' + escapeRegex(remoteId) + '(?:[/?#]|$)');
  return re.test(String(href));
}
function findSidebarLink(remoteId) {
  if (!remoteId) return null;
  const links = document.querySelectorAll('a[href*="/app/"], a[href*="/agent/"], a[href*="/task"]');
  for (const a of links) {
    const href = a.getAttribute('href') || '';
    if (matchesRemoteChatHref(href, remoteId)) return a;
  }
  return null;
}
function getUiBannerText() {
  // Inspect only non-content chrome/banners/dialogs so prompt or model text mentioning
  // "too many requests" / "异常流量" never triggers a false-positive abort.
  const sels = '[role="alert"], [role="dialog"], mat-dialog-container, mat-snack-bar-container, .error-banner, .warning-banner, .cdk-overlay-pane';
  const chunks = [];
  try {
    document.querySelectorAll(sels).forEach(el => {
      if (isVisible(el)) chunks.push(el.innerText || '');
    });
  } catch (_) {}
  if (!findInput() && document.body) {
    const clone = document.body.cloneNode(true);
    clone.querySelectorAll('model-response, user-query, nav, aside, [data-test-id*="conversation"]').forEach(n => n.remove());
    chunks.push((clone.innerText || '').slice(0, 4000));
  }
  return chunks.join('\n');
}
"#;

/// Build JS to probe login wall, challenge/CAPTCHA, rate-limit, DOM selectors, URL, and latest output.
pub fn js_probe_dom(overrides: &SelectorOverrides, target_remote_id: Option<&str>) -> String {
    let ov = selector_arrays_js(overrides);
    let rid = target_remote_id.map(js_str).unwrap_or_else(|| "null".into());
    format!(
        r#"(() => {{
  {ov}
  {COMMON_HELPERS}
  const url = String(location.href || '');
  const title = String(document.title || '');
  const bannerText = getUiBannerText();
  const lowerBanner = bannerText.toLowerCase();
  const isAccounts = url.includes('accounts.google.com') || url.includes('/ServiceLogin');
  const inp = findInput();
  const signInCtrl = findSignInControl();
  const guestBanner = findGuestBanner();
  const accountCtrl = findAccountControl();
  const loginWall = isAccounts || ((!!signInCtrl || !!guestBanner) && !accountCtrl);
  const challengeWall = !!document.querySelector('iframe[src*="recaptcha"], iframe[src*="challenge"], #captcha-form')
    || lowerBanner.includes('verify it\'s you') || lowerBanner.includes('unusual traffic')
    || bannerText.includes('异常流量') || bannerText.includes('验证您的身份');
  const rateLimited = lowerBanner.includes('too many requests') || lowerBanner.includes('try again later')
    || lowerBanner.includes('you\'ve reached your limit') || bannerText.includes('请求过于频繁')
    || bannerText.includes('已达上限');

  const send = findSendBtn();
  const stop = findStopBtn();
  const modeBtn = findModeBtn();
  const resps = findResponses();
  const lastRespNode = resps.nodes.length > 0 ? resps.nodes[resps.nodes.length - 1] : null;
  const lastResp = lastRespNode ? ((lastRespNode.innerText || '').trim() || (lastRespNode.textContent || '').trim()) : '';
  const detectedId = extractRemoteId(url);
  const sidebarEl = findSidebarLink({rid} || detectedId);
  const composerEmpty = inp ? readComposerText(inp.el).trim().length === 0 : true;
  const taskCandidates = Array.from(document.querySelectorAll('a, button, mat-button-toggle, [role="button"], [role="link"], [role="tab"], [role="radio"], [role="menuitem"], mat-list-item, side-nav-action-button, [data-test-id]'))
    .filter(el => !el.closest('model-response, user-query, a[href*="/app/"], [data-test-id*="conversation"]'))
    .map(el => {{
      const txt = String(el.innerText || el.textContent || '').replace(/\s+/g, ' ').trim();
      const aria = String(el.getAttribute('aria-label') || '').trim();
      const href = String(el.getAttribute('href') || '');
      const tid = String(el.getAttribute('data-test-id') || '');
      const cls = String(el.className || '').trim().slice(0, 80);
      const pressed = el.getAttribute('aria-pressed') || el.getAttribute('aria-selected') || el.getAttribute('aria-checked');
      const disabled = !!el.disabled || el.getAttribute('aria-disabled') === 'true';
      const parentTag = el.parentElement ? el.parentElement.tagName.toLowerCase() : '';
      return {{ tag: el.tagName.toLowerCase(), role: el.getAttribute('role'), tid, href, aria, txt: txt.slice(0, 40), cls, pressed, disabled, parent: parentTag, vis: isVisible(el), len: txt.length }};
    }})
    .filter(x => x.len <= 48 && (x.txt === '任务' || x.txt === '对话' || /\btasks?\b/i.test(x.txt) || /\btasks?\b/i.test(x.aria) || /\bagent\b/i.test(x.txt) || /\bagent\b/i.test(x.aria) || x.txt.includes('任务') || /\/(?:agent|tasks?)/i.test(x.href) || /agent|task/i.test(x.tid)))
    .slice(0, 16);
  const modeText = modeBtn ? String(modeBtn.el.innerText || modeBtn.el.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim().slice(0, 48) : '';
  const placeholder = inp ? String(inp.el.getAttribute('data-placeholder') || inp.el.getAttribute('placeholder') || inp.el.getAttribute('aria-label') || '') : '';
  const richTa = document.querySelector('rich-textarea');
  const richPlaceholder = richTa ? String(richTa.getAttribute('placeholder') || richTa.getAttribute('data-placeholder') || richTa.getAttribute('aria-label') || '') : '';
  const taskToggleActive = taskCandidates.some(x => (x.txt === '任务' || x.txt === '任务模式' || /^tasks?$/i.test(x.txt)) && (x.pressed === 'true' || /(?:^|\s|-)(?:selected|active|checked|toggled)(?:$|\s|-)/i.test(x.cls)));
  // Require both a visible composer and a positive signed-in account marker (and no guest sign-in chrome)
  // before reporting logged_in=true; /app renders a guest composer when signed out.
  const loggedIn = !isAccounts && !loginWall && !!inp && !!accountCtrl;
  let diagnosticNote;
  if (isAccounts) {{
    diagnosticNote = 'Redirected to Google sign-in page; sign in inside embedded browser';
  }} else if (loginWall) {{
    diagnosticNote = 'Guest/signed-out session detected (sign-in control visible); sign in inside embedded browser';
  }} else if (!inp) {{
    diagnosticNote = 'Prompt input not found yet';
  }} else if (!accountCtrl) {{
    diagnosticNote = 'Prompt input found, but signed-in Google account marker not detected yet';
  }} else if (!send && composerEmpty) {{
    diagnosticNote = 'Ready (signed in; send button appears once composer has text)';
  }} else {{
    diagnosticNote = 'Ready';
  }}

  return JSON.stringify({{
    url,
    title,
    logged_in: loggedIn,
    login_wall: loginWall,
    challenge_wall: challengeWall,
    rate_limited: rateLimited,
    input_found: !!inp,
    send_found: !!send,
    stop_found: !!stop,
    mode_button_found: !!modeBtn,
    response_count: resps.nodes.length,
    latest_response_len: lastResp.length,
    sidebar_chat_found: !!sidebarEl,
    detected_remote_id: detectedId,
    matched_selectors: {{
      input: inp ? inp.selector : null,
      send: send ? send.selector : null,
      stop: stop ? stop.selector : null,
      mode: modeBtn ? modeBtn.selector : null,
      response: resps.selector,
      account: accountCtrl ? accountCtrl.selector : null,
      sign_in: signInCtrl ? (signInCtrl.selector + ':' + signInCtrl.text) : null,
      guest_banner: guestBanner ? guestBanner.text : null,
      composer_empty: composerEmpty,
      composer_placeholder: placeholder,
      rich_placeholder: richPlaceholder,
      mode_text: modeText,
      task_toggle_active: taskToggleActive,
      task_candidates: taskCandidates
    }},
    diagnostic_note: diagnosticNote
  }});
}})()"#
    )
}

/// Build JS to switch Gemini Web task/tool mode (best-effort bilingual matcher, honest report).
pub fn js_switch_mode(overrides: &SelectorOverrides, mode: &TaskMode) -> String {
    let ov = selector_arrays_js(overrides);
    let candidates = json!(mode.candidate_labels());
    let mode_key = js_str(&mode.as_key());
    format!(
        r#"(() => {{
  {ov}
  {COMMON_HELPERS}
  const modeKey = {mode_key};
  const labels = {candidates};
  if (modeKey === 'default' || labels.length === 0) {{
    const inp = findInput();
    const ph = inp ? String(inp.el.getAttribute('data-placeholder') || inp.el.getAttribute('placeholder') || '') : '';
    const inTaskPh = ph.includes('描述任务') || /describe\s+(your\s+|the\s+)?task/i.test(ph);
    const allToggles = queryAllDeep('mat-button-toggle button, mat-button-toggle, gem-segmented-button button, [role="tab"], [role="radio"], button')
      .filter(el => isNotHidden(el) && !el.closest('nav, aside, bard-sidenav, model-response, user-query, [data-test-id*="conversation"], a[href*="/app/"], a[href*="/agent"]'));
    const taskTogglePressed = allToggles.some(el => {{
      const t = String(el.innerText || el.textContent || '').replace(/\s+/g, ' ').trim().toLowerCase();
      const pressed = el.getAttribute('aria-pressed') === 'true' || el.getAttribute('aria-selected') === 'true' || el.getAttribute('aria-checked') === 'true';
      return pressed && (t === '任务' || t === '任务模式' || t === 'task' || t === 'tasks');
    }});
    if (inTaskPh || taskTogglePressed) {{
      const chatLabels = new Set(['对话', '对话模式', 'chat', 'chat mode']);
      const chatBtn = allToggles.find(el => {{
        const t = String(el.innerText || el.textContent || '').replace(/\s+/g, ' ').trim().toLowerCase();
        const a = String(el.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim().toLowerCase();
        return el.children.length <= 3 && (chatLabels.has(t) || chatLabels.has(a));
      }});
      if (chatBtn) {{
        clickMouse(chatBtn);
        return JSON.stringify({{ applied: true, needs_settle: true, note: 'switched back to chat/default toggle' }});
      }}
    }}
    return JSON.stringify({{ applied: true, note: 'default mode active' }});
  }}
  function isConversationItem(el) {{
    if (!el) return true;
    if (el.closest('model-response, user-query, [data-test-id*="conversation"]')) return true;
    const href = String(el.getAttribute('href') || (el.closest('a') ? el.closest('a').getAttribute('href') || '' : ''));
    return /\/(?:app|agent|tasks?)\/[a-zA-Z0-9_-]{{6,}}(?:[/?#]|$)/.test(href);
  }}
  function normalizeNavLabel(s) {{
    return String(s || '')
      .replace(/\s+/g, ' ')
      .trim()
      .replace(/\s*(?:新|new|beta|preview|预览|实验性)\s*$/i, '')
      .trim()
      .toLowerCase();
  }}
  function clickSidebarAgent() {{
    const curPath = String(location.pathname || '').toLowerCase();
    if (/^\/agent(?:\/|$)/.test(curPath)) {{
      return 'already-in:' + curPath;
    }}
    const directCandidates = Array.from(document.querySelectorAll('a[href="/agent"], a[href$="/agent"], a[href*="/agent?"], a[aria-label="Agent" i]'))
      .filter(el => isNotHidden(el) && !isConversationItem(el));
    const visDirect = directCandidates.find(isVisible) || directCandidates[0];
    if (visDirect) {{
      const label = (visDirect.innerText || visDirect.getAttribute('aria-label') || visDirect.getAttribute('href') || 'Agent').replace(/\s+/g, ' ').trim();
      visDirect.click();
      return label;
    }}
    return null;
  }}
  function clickTaskModeToggle() {{
    // Gemini Web renders a dedicated segmented toggle ("对话 | 任务" / "Chat | Task") right under the composer.
    // Never click sidebar "Agent" (/agent) here — Agent mode is separate from Task mode.
    const inp = findInput();
    const ph = inp ? String(inp.el.getAttribute('data-placeholder') || inp.el.getAttribute('placeholder') || '') : '';
    if (ph.includes('描述任务') || /describe\s+(your\s+|the\s+)?task/i.test(ph)) {{
      return 'already-active:' + ph;
    }}
    const toggleLabels = new Set(['任务', '任务模式', 'task', 'tasks', 'task mode']);
    const els = Array.from(document.querySelectorAll('mat-button-toggle button, mat-button-toggle, [role="tab"], [role="radio"], [role="button"], button, span, div'))
      .filter(el => isNotHidden(el) && !inForbiddenZone(el));
    // Prefer interactive elements (button / role=tab / role=radio / mat-button-toggle) before generic span/div.
    const score = el => {{
      const tag = el.tagName.toLowerCase();
      const role = String(el.getAttribute('role') || '').toLowerCase();
      if (tag === 'button' || role === 'tab' || role === 'radio') return 0;
      if (tag === 'mat-button-toggle' || role === 'button') return 1;
      return 2;
    }};
    const matched = [];
    for (const el of els) {{
      if (el.children.length > 3) continue;
      const inner = String(el.innerText || el.textContent || '').replace(/\s+/g, ' ').trim().toLowerCase();
      const aria = String(el.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim().toLowerCase();
      if (toggleLabels.has(inner) || toggleLabels.has(aria)) {{
        const href = String(el.getAttribute('href') || (el.closest('a') ? el.closest('a').getAttribute('href') || '' : ''));
        if (/\/agent(?:[/?#]|$)/i.test(href)) continue;
        matched.push(el);
      }}
    }}
    matched.sort((a, b) => (score(a) - score(b)) || ((isVisible(b) ? 1 : 0) - (isVisible(a) ? 1 : 0)));
    const target = matched[0];
    if (target) {{
      const lbl = (target.innerText || target.getAttribute('aria-label') || '任务').replace(/\s+/g, ' ').trim();
      const clsBefore = String(target.className || '').trim().slice(0, 60);
      const pressedBefore = target.getAttribute('aria-pressed') || target.getAttribute('aria-selected') || target.getAttribute('aria-checked');
      try {{
        const r = target.getBoundingClientRect();
        const cx = r.left + r.width / 2;
        const cy = r.top + r.height / 2;
        target.scrollIntoView({{ block: 'center', behavior: 'instant' }});
        target.focus && target.focus();
        target.dispatchEvent(new PointerEvent('pointerover', {{ bubbles: true, cancelable: true, clientX: cx, clientY: cy, pointerType: 'mouse' }}));
        target.dispatchEvent(new MouseEvent('mouseover', {{ bubbles: true, cancelable: true, clientX: cx, clientY: cy }}));
        target.dispatchEvent(new PointerEvent('pointerdown', {{ bubbles: true, cancelable: true, clientX: cx, clientY: cy, button: 0, pointerType: 'mouse' }}));
        target.dispatchEvent(new MouseEvent('mousedown', {{ bubbles: true, cancelable: true, clientX: cx, clientY: cy, button: 0 }}));
        target.dispatchEvent(new PointerEvent('pointerup', {{ bubbles: true, cancelable: true, clientX: cx, clientY: cy, button: 0, pointerType: 'mouse' }}));
        target.dispatchEvent(new MouseEvent('mouseup', {{ bubbles: true, cancelable: true, clientX: cx, clientY: cy, button: 0 }}));
      }} catch (_) {{}}
      target.click();
      return lbl + ' (' + target.tagName.toLowerCase() + ', count=' + matched.length + ', before=' + (pressedBefore || clsBefore || 'none') + ')';
    }}
    return null;
  }}
  function inForbiddenZone(el) {{
    return !!el.closest('nav, aside, bard-sidenav, model-response, user-query, [data-test-id*="conversation"], a[href*="/app/"], a[href*="/agent"]');
  }}
  function clickMatchingItem() {{
    const items = Array.from(document.querySelectorAll('input-area-v2 button, rich-textarea ~ * button, [role="toolbar"] button, .toolbox-drawer-item-list-button, [role="menuitem"], [role="option"], [role="radio"], mat-option, button'))
      .filter(el => isVisible(el) && !inForbiddenZone(el));
    // Pass 1: exact text/aria match.
    for (const label of labels) {{
      const l = String(label).toLowerCase();
      for (const el of items) {{
        const txt = ((el.innerText || '') + ' ' + (el.getAttribute('aria-label') || '')).trim().toLowerCase();
        const inner = normalizeNavLabel(el.innerText || '');
        const aria = normalizeNavLabel(el.getAttribute('aria-label') || '');
        if (inner === l || aria === l || txt === l) {{
          el.click();
          return label;
        }}
      }}
    }}
    // Pass 2: short contained label match restricted to non-sidebar tool/menu items.
    for (const label of labels) {{
      const l = String(label).toLowerCase();
      for (const el of items) {{
        const txt = ((el.innerText || '') + ' ' + (el.getAttribute('aria-label') || '')).trim().toLowerCase();
        if (txt.length <= 32 && txt.includes(l)) {{
          el.click();
          return label;
        }}
      }}
    }}
    return null;
  }}
  // Task mode ("对话 | 任务" toggle pill below composer) is distinct from sidebar "Agent" (/agent).
  if (modeKey === 'task') {{
    const toggleHit = clickTaskModeToggle();
    if (toggleHit) {{
      return JSON.stringify({{ applied: true, verify_task: !toggleHit.startsWith('already-active:'), needs_settle: !toggleHit.startsWith('already-active:'), note: 'switched task toggle: ' + toggleHit }});
    }}
    return JSON.stringify({{ applied: false, retryable: true, note: 'task mode toggle ("任务" / "Task") not mounted yet' }});
  }}
  if (modeKey === 'agent') {{
    const agentHit = clickSidebarAgent();
    if (agentHit) {{
      return JSON.stringify({{ applied: true, needs_settle: !agentHit.startsWith('already-in:'), note: 'switched to Agent mode: ' + agentHit }});
    }}
  }}
  // Direct tool chip match next (e.g., Canvas / Deep Research / Tasks pills).
  const direct = clickMatchingItem();
  if (direct) {{
    return JSON.stringify({{ applied: true, note: 'matched tool pill: ' + direct }});
  }}
  const btn = findModeBtn();
  if (!btn) {{
    return JSON.stringify({{ applied: false, note: 'mode/tool picker button not found on page; staying in current mode' }});
  }}
  btn.el.click();
  // Return menu opened marker; Rust waits briefly then runs js_pick_open_menu_mode.
  return JSON.stringify({{ applied: false, menu_opened: true, note: 'opened mode menu: ' + btn.selector }});
}})()"#
    )
}

pub fn js_pick_open_menu_mode(mode: &TaskMode) -> String {
    let candidates = json!(mode.candidate_labels());
    format!(
        r#"(() => {{
  const OV = {{ input: [], send: [], stop: [], resp: [], mode: [], newChat: [] }};
  {COMMON_HELPERS}
  const labels = {candidates};
  const all = queryAllDeep('[role="menuitem"], [role="option"], [role="radio"], mat-option, [role="listbox"] button, .cdk-overlay-pane button');
  const vis = all.filter(isVisible);
  const items = vis.length > 0 ? vis : all.filter(isNotHidden);
  for (const label of labels) {{
    const l = String(label).toLowerCase();
    for (const el of items) {{
      const txt = ((el.innerText || '') + ' ' + (el.getAttribute('aria-label') || '')).trim().toLowerCase();
      if (txt === l || (txt.length <= 56 && txt.includes(l))) {{
        el.click();
        return JSON.stringify({{ applied: true, note: 'selected menu option: ' + label }});
      }}
    }}
  }}
  // Close menu cleanly via Escape if option wasn't found.
  document.dispatchEvent(new KeyboardEvent('keydown', {{ key: 'Escape', code: 'Escape', bubbles: true }}));
  return JSON.stringify({{ applied: false, note: 'requested mode option not found in open menu; kept existing mode' }});
}})()"#
    )
}

/// Step 1 of Gemini Web model selection: check whether the composer model button already
/// displays the requested high-tier model label; otherwise click it to open the dropdown menu.
pub fn js_open_model_picker(overrides: &SelectorOverrides, model_raw: &str) -> String {
    let ov = selector_arrays_js(overrides);
    let candidates = json!(crate::models::model_candidate_labels(model_raw));
    let req_lower = model_raw.trim().to_ascii_lowercase();
    let wants_low = ["flash", "fast", "low", "lite", "低", "快速", "极速"]
        .iter()
        .any(|t| req_lower.contains(t));
    let wants_highest = matches!(
        req_lower.replace(['-', ' '], "_").as_str(),
        "highest" | "best" | "max" | "high" | "ultra" | "pro_high" | "auto_high"
    );
    format!(
        r#"(() => {{
  {ov}
  {COMMON_HELPERS}
  const labels = {candidates};
  const wantsLow = {wants_low};
  const wantsHighest = {wants_highest};
  if (labels.length === 0) {{
    return JSON.stringify({{ applied: true, note: 'default/auto model active' }});
  }}
  const btn = findModeBtn();
  if (!btn) {{
    return JSON.stringify({{ applied: false, note: 'model picker button not found on page; kept current model' }});
  }}
  const curText = String(btn.el.innerText || btn.el.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim();
  const curLower = curText.toLowerCase();
  const hasHighToken = /\b(?:ultra|xhigh|high|max|pro)\b/.test(curLower) || curText.includes('超高') || curText.includes('高') || curText.includes('深度思考');
  const hasLowToken = /\b(?:low|lite|flash|fast|quick)\b/.test(curLower) || curText.includes('低') || curText.includes('快速') || curText.includes('极速');
  if (wantsHighest) {{
    if (!hasLowToken && (
      curLower === 'neon'
      || curLower.startsWith('neon ')
      || curText.startsWith('氖')
      || (hasHighToken && (
        curLower.includes('ultra')
        || curLower.includes('xhigh')
        || curText.includes('超高')
        || curLower.includes('3 pro')
        || curLower.includes('pro high')
        || curLower.includes('neon high')
        || curText.includes('Neon 高')
        || curText.includes('氖 高')
        || curLower.includes('helium high')
        || curText.includes('Helium 高')
        || curText.includes('氦 高')
      ))
    )) {{
      return JSON.stringify({{ applied: true, note: 'already on highest-tier model: ' + curText }});
    }}
  }} else {{
    for (const label of labels) {{
      const l = String(label).toLowerCase();
      if (curLower === l || (curLower.includes(l) && (wantsLow || hasHighToken || !hasLowToken))) {{
        // If user asked for a family like "helium"/"neon" (high preferred) and button lacks explicit High/高 token,
        // open the dropdown anyway so we can upgrade to "氦 高" / "Neon High" when available.
        const isBaseFamily = l === 'helium' || l === '氦' || l === 'neon' || l === '氖' || l === 'hydrogen' || l === '氢' || l === 'carbon' || l === '碳';
        if (!wantsLow && isBaseFamily && !hasHighToken) {{
          continue;
        }}
        return JSON.stringify({{ applied: true, note: 'already on model: ' + curText }});
      }}
    }}
  }}
  const alreadyOpen = queryAllDeep('.cdk-overlay-container [role="menuitemradio"], .cdk-overlay-container [role="menuitem"], .cdk-overlay-container [role="option"], .mat-mdc-menu-content button, bard-mode-switcher-menu button')
    .some(isNotHidden);
  if (!alreadyOpen) {{
    btn.el.click();
  }}
  return JSON.stringify({{ applied: false, menu_opened: true, note: 'opened model picker from: ' + curText }});
}})()"#
    )
}

/// Step 2 of Gemini Web model selection: pick the highest-scoring matching option inside
/// the opened menu, preferring higher-tier variants (`Ultra`/`XHigh`/`High`/`高`/`Pro`)
/// unless a fast/low tier was explicitly requested.
pub fn js_pick_model_option(model_raw: &str, close_on_miss: bool) -> String {
    let candidates = json!(crate::models::model_candidate_labels(model_raw));
    let req_lower = model_raw.trim().to_ascii_lowercase();
    let wants_low = ["flash", "fast", "low", "lite", "低", "快速", "极速"]
        .iter()
        .any(|t| req_lower.contains(t));
    format!(
        r#"(() => {{
  const OV = {{ input: [], send: [], stop: [], resp: [], mode: [], newChat: [] }};
  {COMMON_HELPERS}
  const labels = {candidates};
  const wantsLow = {wants_low};
  const closeOnMiss = {close_on_miss};
  const all = queryAllDeep('.cdk-overlay-container [role="menuitemradio"], .cdk-overlay-container [role="menuitem"], .cdk-overlay-container [role="option"], .cdk-overlay-container mat-option, .cdk-overlay-container button, .mat-mdc-menu-content button, .mat-mdc-menu-item, bard-mode-switcher-menu [role="menuitemradio"], bard-mode-switcher-menu [role="menuitem"], bard-mode-switcher-menu button, [role="menuitemradio"], [role="menuitem"], [role="option"], [role="radio"], mat-option');
  const isComposerChrome = el => {{
    if (!el) return true;
    if (el.closest && el.closest('input-area-v2, rich-textarea, nav, aside, bard-sidenav, header, model-response, user-query')) return true;
    if (el.matches && el.matches('button[data-test-id*="bard-mode" i]')) return true;
    const lbl = String(el.innerText || el.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim().toLowerCase();
    return lbl === '发送' || lbl === 'send' || lbl.includes('上传') || lbl.includes('upload') || lbl.includes('语音输入') || lbl.includes('microphone');
  }};
  const vis = all.filter(el => isVisible(el) && !isComposerChrome(el));
  const items = vis.length > 0 ? vis : all.filter(el => isNotHidden(el) && !isComposerChrome(el));
  const seen = [];
  for (const el of items) {{
    const txt = String(el.innerText || el.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim();
    if (txt && txt.length <= 80 && !seen.includes(txt)) seen.push(txt);
  }}
  function tierBonus(txt) {{
    if (wantsLow) return 0;
    const tl = txt.toLowerCase();
    let bonus = 0;
    if (tl.includes('ultra') || tl.includes('xhigh') || txt.includes('超高')) bonus += 40;
    else if (/\bhigh\b|\bmax\b/.test(tl) || txt.includes('高')) bonus += 30;
    if (/\bpro\b/.test(tl) || tl.includes('3 pro') || tl.includes('2.5 pro') || txt.includes('高级')) bonus += 20;
    if (tl.includes('thinking') || txt.includes('深度思考')) bonus += 10;
    if (/\blow\b|\blite\b|\bflash\b|\bfast\b/.test(tl) || txt.includes('低') || txt.includes('快速') || txt.includes('极速')) bonus -= 30;
    return bonus;
  }}
  let best = null;
  for (const el of items) {{
    const txt = String(el.innerText || el.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim();
    if (!txt || txt.length > 96) continue;
    const tl = txt.toLowerCase();
    for (let idx = 0; idx < labels.length; idx++) {{
      const l = String(labels[idx]).toLowerCase();
      let matchBonus = -1;
      if (tl === l) matchBonus = 200;
      else if (tl.startsWith(l + ' ') || tl.endsWith(' ' + l) || tl.includes(' ' + l + ' ')) matchBonus = 140;
      else if (tl.includes(l)) matchBonus = 90;
      if (matchBonus > 0) {{
        const orderBonus = Math.max(0, 60 - idx * 4);
        const score = matchBonus + orderBonus + tierBonus(txt);
        if (!best || score > best.score) {{
          best = {{ el, txt, score }};
        }}
        break;
      }}
    }}
  }}
  if (best) {{
    best.el.click();
    return JSON.stringify({{ applied: true, available_count: seen.length, note: 'selected model: ' + best.txt + ' (score=' + best.score + ')' }});
  }}
  if (closeOnMiss) {{
    document.dispatchEvent(new KeyboardEvent('keydown', {{ key: 'Escape', code: 'Escape', bubbles: true }}));
  }}
  return JSON.stringify({{ applied: false, available_count: seen.length, note: 'model option not found; available=[' + seen.slice(0, 12).join(', ') + ']' }});
}})()"#
    )
}

/// Focus the composer input box and clear any stale draft.
pub fn js_focus_input(overrides: &SelectorOverrides) -> String {
    let ov = selector_arrays_js(overrides);
    format!(
        r#"(() => {{
  {ov}
  {COMMON_HELPERS}
  const hit = findInput();
  if (!hit) return JSON.stringify({{ ok: false, error: 'prompt input not found' }});
  const el = hit.el;
  el.scrollIntoView({{ block: 'center', behavior: 'instant' }});
  el.focus();
  if (el.tagName === 'TEXTAREA' || el.tagName === 'INPUT') {{
    el.value = '';
    el.dispatchEvent(new Event('input', {{ bubbles: true }}));
  }} else {{
    const sel = window.getSelection();
    const range = document.createRange();
    range.selectNodeContents(el);
    sel.removeAllRanges();
    sel.addRange(range);
    document.execCommand('delete', false, null);
  }}
  return JSON.stringify({{ ok: true, selector: hit.selector }});
}})()"#
    )
}

/// Execute one discrete human typing step on the focused Gemini Web composer.
pub fn js_typing_step(overrides: &SelectorOverrides, step: &TypingStep) -> String {
    let ov = selector_arrays_js(overrides);
    match step {
        TypingStep::MovePointer { x, y, .. } => format!(
            r#"(() => {{
  const px = Math.round({x} * window.innerWidth);
  const py = Math.round({y} * window.innerHeight);
  const target = document.elementFromPoint(px, py) || document.body;
  if (target) {{
    target.dispatchEvent(new PointerEvent('pointermove', {{ bubbles: true, cancelable: true, clientX: px, clientY: py, pointerType: 'mouse' }}));
    target.dispatchEvent(new MouseEvent('mousemove', {{ bubbles: true, cancelable: true, clientX: px, clientY: py }}));
  }}
  return JSON.stringify({{ ok: true }});
}})()"#
        ),
        TypingStep::InsertChar { ch, .. } => {
            let lit = js_str(ch);
            let mut shift_key = false;
            let code = if ch == " " {
                "Space".to_string()
            } else if let Some(c) = ch.chars().next() {
                if c.is_ascii_alphabetic() {
                    shift_key = c.is_ascii_uppercase();
                    format!("Key{}", c.to_ascii_uppercase())
                } else if c.is_ascii_digit() {
                    format!("Digit{c}")
                } else {
                    shift_key = matches!(
                        c,
                        '!' | '@' | '#' | '$' | '%' | '^' | '&' | '*' | '(' | ')'
                            | '_' | '+' | '{' | '}' | '|' | ':' | '"' | '<' | '>' | '?' | '~'
                    );
                    "Unidentified".to_string()
                }
            } else {
                "Unidentified".to_string()
            };
            let code_lit = js_str(&code);
            format!(
                r#"(() => {{
  {ov}
  {COMMON_HELPERS}
  const hit = findInput();
  if (!hit) return JSON.stringify({{ ok: false, error: 'input lost' }});
  const el = hit.el;
  if (document.activeElement !== el) el.focus();
  const ch = {lit};
  el.dispatchEvent(new KeyboardEvent('keydown', {{ key: ch, code: {code_lit}, shiftKey: {shift_key}, bubbles: true, cancelable: true }}));
  if (el.tagName === 'TEXTAREA' || el.tagName === 'INPUT') {{
    const s = el.selectionStart ?? el.value.length;
    const e = el.selectionEnd ?? el.value.length;
    el.value = el.value.slice(0, s) + ch + el.value.slice(e);
    el.selectionStart = el.selectionEnd = s + ch.length;
    el.dispatchEvent(new InputEvent('input', {{ bubbles: true, data: ch, inputType: 'insertText' }}));
  }} else {{
    document.execCommand('insertText', false, ch);
  }}
  el.dispatchEvent(new KeyboardEvent('keyup', {{ key: ch, code: {code_lit}, shiftKey: {shift_key}, bubbles: true }}));
  return JSON.stringify({{ ok: true }});
}})()"#
            )
        }
        TypingStep::ImeCommit {
            preedit, committed, ..
        } => {
            let pre = js_str(preedit);
            let com = js_str(committed);
            format!(
                r#"(() => {{
  {ov}
  {COMMON_HELPERS}
  const hit = findInput();
  if (!hit) return JSON.stringify({{ ok: false, error: 'input lost' }});
  const el = hit.el;
  if (document.activeElement !== el) el.focus();
  const pre = {pre};
  const com = {com};
  el.dispatchEvent(new CompositionEvent('compositionstart', {{ bubbles: true, cancelable: true, data: '' }}));
  el.dispatchEvent(new CompositionEvent('compositionupdate', {{ bubbles: true, cancelable: true, data: pre }}));
  el.dispatchEvent(new CompositionEvent('compositionend', {{ bubbles: true, cancelable: true, data: com }}));
  if (el.tagName === 'TEXTAREA' || el.tagName === 'INPUT') {{
    const s = el.selectionStart ?? el.value.length;
    const e = el.selectionEnd ?? el.value.length;
    el.value = el.value.slice(0, s) + com + el.value.slice(e);
    el.selectionStart = el.selectionEnd = s + com.length;
    el.dispatchEvent(new InputEvent('input', {{ bubbles: true, data: com, inputType: 'insertFromComposition' }}));
  }} else {{
    document.execCommand('insertText', false, com);
  }}
  return JSON.stringify({{ ok: true }});
}})()"#
            )
        }
        TypingStep::PasteText { text, .. } => {
            let lit = js_str(text);
            format!(
                r#"(() => {{
  {ov}
  {COMMON_HELPERS}
  const hit = findInput();
  if (!hit) return JSON.stringify({{ ok: false, error: 'input lost' }});
  const el = hit.el;
  if (document.activeElement !== el) el.focus();
  const txt = {lit};
  const readVal = () => (el.tagName === 'TEXTAREA' || el.tagName === 'INPUT') ? (el.value || '') : (el.innerText || el.textContent || '');
  const before = readVal();
  let handled = false;
  try {{
    const dt = new DataTransfer();
    dt.setData('text/plain', txt);
    const ev = new ClipboardEvent('paste', {{ clipboardData: dt, bubbles: true, cancelable: true }});
    try {{
      if (!ev.clipboardData || !ev.clipboardData.getData('text/plain')) {{
        Object.defineProperty(ev, 'clipboardData', {{ value: dt, configurable: true }});
      }}
    }} catch (_) {{}}
    el.dispatchEvent(ev);
    const after = readVal();
    if (ev.defaultPrevented || after.length > before.length || after.includes(txt)) handled = true;
  }} catch (_) {{}}
  if (!handled) {{
    if (el.tagName === 'TEXTAREA' || el.tagName === 'INPUT') {{
      const s = el.selectionStart ?? el.value.length;
      const e = el.selectionEnd ?? el.value.length;
      el.value = el.value.slice(0, s) + txt + el.value.slice(e);
      el.selectionStart = el.selectionEnd = s + txt.length;
      el.dispatchEvent(new InputEvent('input', {{ bubbles: true, data: txt, inputType: 'insertFromPaste' }}));
    }} else {{
      document.execCommand('insertText', false, txt);
    }}
  }}
  return JSON.stringify({{ ok: true, method: handled ? 'clipboard_paste' : 'insert_fallback' }});
}})()"#
            )
        }
        TypingStep::Backspace { .. } => format!(
            r#"(() => {{
  {ov}
  {COMMON_HELPERS}
  const hit = findInput();
  if (!hit) return JSON.stringify({{ ok: false, error: 'input lost' }});
  const el = hit.el;
  if (document.activeElement !== el) el.focus();
  el.dispatchEvent(new KeyboardEvent('keydown', {{ key: 'Backspace', code: 'Backspace', bubbles: true, cancelable: true }}));
  if (el.tagName === 'TEXTAREA' || el.tagName === 'INPUT') {{
    const s = el.selectionStart ?? el.value.length;
    const e = el.selectionEnd ?? el.value.length;
    if (s > 0 && s === e) {{
      el.value = el.value.slice(0, s - 1) + el.value.slice(e);
      el.selectionStart = el.selectionEnd = s - 1;
    }} else if (e > s) {{
      el.value = el.value.slice(0, s) + el.value.slice(e);
      el.selectionStart = el.selectionEnd = s;
    }}
    el.dispatchEvent(new InputEvent('input', {{ bubbles: true, inputType: 'deleteContentBackward' }}));
  }} else {{
    document.execCommand('delete', false, null);
  }}
  el.dispatchEvent(new KeyboardEvent('keyup', {{ key: 'Backspace', code: 'Backspace', bubbles: true }}));
  return JSON.stringify({{ ok: true }});
}})()"#
        ),
        TypingStep::NewLineShiftEnter { .. } => format!(
            r#"(() => {{
  {ov}
  {COMMON_HELPERS}
  const hit = findInput();
  if (!hit) return JSON.stringify({{ ok: false, error: 'input lost' }});
  const el = hit.el;
  if (document.activeElement !== el) el.focus();
  el.dispatchEvent(new KeyboardEvent('keydown', {{ key: 'Enter', code: 'Enter', shiftKey: true, bubbles: true, cancelable: true }}));
  if (el.tagName === 'TEXTAREA' || el.tagName === 'INPUT') {{
    const s = el.selectionStart ?? el.value.length;
    const e = el.selectionEnd ?? el.value.length;
    el.value = el.value.slice(0, s) + '\n' + el.value.slice(e);
    el.selectionStart = el.selectionEnd = s + 1;
    el.dispatchEvent(new InputEvent('input', {{ bubbles: true, inputType: 'insertLineBreak' }}));
  }} else {{
    const ok = document.execCommand('insertLineBreak', false, null);
    if (!ok) document.execCommand('insertText', false, '\n');
  }}
  el.dispatchEvent(new KeyboardEvent('keyup', {{ key: 'Enter', code: 'Enter', shiftKey: true, bubbles: true }}));
  return JSON.stringify({{ ok: true }});
}})()"#
        ),
        TypingStep::Submit => js_submit(overrides),
        TypingStep::Pause { .. } | TypingStep::PreSubmitPause { .. } => {
            "JSON.stringify({ ok: true })".to_string()
        }
    }
}

/// Verify the composer editor contains the expected prompt (normalizing whitespace/line endings)
/// before pressing Send, preventing garbled sends after typos/IME events.
pub fn js_read_input_text(overrides: &SelectorOverrides) -> String {
    let ov = selector_arrays_js(overrides);
    format!(
        r#"(() => {{
  {ov}
  {COMMON_HELPERS}
  const hit = findInput();
  if (!hit) return JSON.stringify({{ ok: false, text: '' }});
  const el = hit.el;
  const text = (el.tagName === 'TEXTAREA' || el.tagName === 'INPUT') ? (el.value || '') : (el.innerText || el.textContent || '');
  return JSON.stringify({{ ok: true, text }});
}})()"#
    )
}

/// Fallback replace-input helper if Quill editor swallowed a simulated backspace/newline.
pub fn js_sync_input_exact(overrides: &SelectorOverrides, expected_text: &str) -> String {
    let ov = selector_arrays_js(overrides);
    let lit = js_str(expected_text);
    format!(
        r#"(() => {{
  {ov}
  {COMMON_HELPERS}
  const hit = findInput();
  if (!hit) return JSON.stringify({{ ok: false, error: 'input not found' }});
  const el = hit.el;
  el.focus();
  const val = {lit};
  if (el.tagName === 'TEXTAREA' || el.tagName === 'INPUT') {{
    el.value = val;
    el.dispatchEvent(new InputEvent('input', {{ bubbles: true, inputType: 'insertText' }}));
  }} else {{
    const sel = window.getSelection();
    const range = document.createRange();
    range.selectNodeContents(el);
    sel.removeAllRanges();
    sel.addRange(range);
    document.execCommand('delete', false, null);
    document.execCommand('insertText', false, val);
  }}
  return JSON.stringify({{ ok: true }});
}})()"#
    )
}

/// Click Send button (with safe Enter key fallback only if button absent; never fakes success when send is disabled).
pub fn js_submit(overrides: &SelectorOverrides) -> String {
    let ov = selector_arrays_js(overrides);
    format!(
        r#"(() => {{
  {ov}
  {COMMON_HELPERS}
  const btn = findSendBtn();
  if (btn) {{
    const isDisabled = !!btn.el.disabled || btn.el.getAttribute('aria-disabled') === 'true';
    if (isDisabled) {{
      return JSON.stringify({{ ok: false, send_disabled: true, error: 'send button is still disabled (attachment upload or input pending)' }});
    }}
    const r = btn.el.getBoundingClientRect();
    const cx = r.left + r.width / 2;
    const cy = r.top + r.height / 2;
    try {{
      btn.el.dispatchEvent(new PointerEvent('pointerover', {{ bubbles: true, clientX: cx, clientY: cy }}));
      btn.el.dispatchEvent(new MouseEvent('mouseover', {{ bubbles: true, clientX: cx, clientY: cy }}));
    }} catch (_) {{}}
    btn.el.click();
    return JSON.stringify({{ ok: true, send_disabled: false, method: 'click:' + btn.selector }});
  }}
  const inp = findInput();
  if (inp) {{
    inp.el.focus();
    inp.el.dispatchEvent(new KeyboardEvent('keydown', {{ key: 'Enter', code: 'Enter', bubbles: true, cancelable: true }}));
    inp.el.dispatchEvent(new KeyboardEvent('keyup', {{ key: 'Enter', code: 'Enter', bubbles: true }}));
    return JSON.stringify({{ ok: true, send_disabled: false, method: 'enter_fallback' }});
  }}
  return JSON.stringify({{ ok: false, send_disabled: false, error: 'neither send button nor input found' }});
}})()"#
    )
}

/// Poll current latest model response, generation indicator, and conversation URL.
pub fn js_poll_response(overrides: &SelectorOverrides) -> String {
    let ov = selector_arrays_js(overrides);
    format!(
        r#"(() => {{
  {ov}
  {COMMON_HELPERS}
  const url = String(location.href || '');
  const stop = findStopBtn();
  const resps = findResponses();
  const lastNode = resps.nodes.length > 0 ? resps.nodes[resps.nodes.length - 1] : null;
  // Standard visible rendered DOM serializer: restores markdown code fences from
  // visible <code-block>/<pre><code> elements without touching raw APIs or page scripts.
  const extractCodeFence = (cb) => {{
    const pre = cb.tagName === 'PRE' ? cb : (cb.querySelector && cb.querySelector('pre'));
    const codeEl = (pre && pre.querySelector && pre.querySelector('code'))
      || (cb.querySelector && cb.querySelector('code'))
      || pre;
    if (!codeEl) return null;
    let lang = '';
    const langMatch = String(codeEl.className || '').match(/language-([a-zA-Z0-9_+#.-]+)/i);
    if (langMatch) lang = langMatch[1].toLowerCase();
    if (!lang && cb.querySelector) {{
      const hdr = cb.querySelector('.code-block-decoration span, .code-block-decoration div, [class*="language" i]');
      if (hdr) {{
        const rawLang = String(hdr.textContent || '').trim().split(/\s+/)[0] || '';
        if (/^[a-zA-Z0-9_+#.-]{{1,20}}$/.test(rawLang) && !/^(copy|download|复制|下载|代码)$/i.test(rawLang)) {{
          lang = rawLang.toLowerCase();
        }}
      }}
    }}
    const code = String(codeEl.textContent || '').replace(/\r\n/g, '\n').replace(/\n+$/, '');
    return '\n```' + lang + '\n' + code + '\n```\n';
  }};
  const serializeVisible = (node) => {{
    if (!node) return '';
    if (node.nodeType === 3) return node.nodeValue || '';
    if (node.nodeType !== 1) return '';
    const tag = node.tagName ? node.tagName.toUpperCase() : '';
    if (tag === 'SCRIPT' || tag === 'STYLE' || tag === 'NOSCRIPT' || tag === 'SVG') return '';
    if (tag === 'BR') return '\n';
    if (tag === 'CODE-BLOCK' || (node.matches && node.matches('.code-block')) || tag === 'PRE') {{
      const fenced = extractCodeFence(node);
      if (fenced !== null) return fenced;
    }}
    if (tag === 'CODE' && !(node.closest && node.closest('pre'))) {{
      const inline = String(node.textContent || '').trim();
      if (inline && !inline.includes('\n')) return '`' + inline + '`';
      return inline;
    }}
    if (node.classList && node.classList.contains('code-block-decoration')) return '';
    let out = '';
    const isBlock = /^(P|DIV|LI|TR|H[1-6]|BLOCKQUOTE|SECTION|ARTICLE|TABLE)$/.test(tag);
    for (const child of node.childNodes || []) out += serializeVisible(child);
    if (isBlock && out && !out.endsWith('\n')) out += '\n';
    if (tag === 'TD' || tag === 'TH') out += '\t';
    return out;
  }};
  const hasCodeBlock = !!(lastNode && lastNode.querySelector && lastNode.querySelector('code-block, pre code, .code-block'));
  let text = lastNode
    ? (hasCodeBlock
        ? serializeVisible(lastNode).replace(/\n{{3,}}/g, '\n\n').trim()
        : ((lastNode.innerText || '').trim() || (lastNode.textContent || '').trim()))
    : '';
  // Canvas / Immersive Editor / Task artifact extraction (matches open side panels & sibling code cards).
  const extractCanvasArtifacts = () => {{
    const inpHit = findInput();
    const inpEl = inpHit ? inpHit.el : null;
    const parts = [];
    const seenSigs = new Set();
    const compactSig = s => String(s || '').replace(/\s+/g, '').slice(0, 120);
    const baseSig = compactSig(text);
    const pushPart = raw => {{
      const cleaned = String(raw || '').replace(/\r\n/g, '\n').replace(/\n{{3,}}/g, '\n\n').trim();
      if (!cleaned) return;
      const sig = compactSig(cleaned);
      if (!sig || (baseSig && (baseSig.includes(sig) || sig.includes(baseSig.slice(0, 80))))) return;
      if (seenSigs.has(sig)) return;
      seenSigs.add(sig);
      parts.push(cleaned);
    }};
    const panelSels = [
      'immersive-editor',
      'code-immersive-panel',
      'immersive-panel',
      'canvas-panel',
      'canvas-editor',
      'artifact-viewer',
      'extended-response-panel',
      '[data-test-id*="immersive" i]',
      '[data-test-id*="canvas" i]',
      '[data-test-id*="artifact-content" i]',
      '.cm-content',
      '.monaco-editor .view-lines'
    ];
    for (const sel of panelSels) {{
      try {{
        for (const el of queryAllDeep(sel)) {{
          if (!isNotHidden(el)) continue;
          if (el.closest && el.closest('user-query, nav, aside, bard-sidenav, header')) continue;
          if (inpEl && (el === inpEl || el.contains(inpEl) || inpEl.contains(el))) continue;
          if (el.matches && (el.matches('.cm-content') || el.matches('.monaco-editor .view-lines'))) {{
            const lines = Array.from(el.querySelectorAll('.cm-line, .view-line'))
              .map(l => String(l.innerText || l.textContent || ''));
            pushPart(lines.length > 0 ? lines.join('\n') : (el.innerText || el.textContent || ''));
          }} else if (el.querySelector && el.querySelector('.cm-content')) {{
            const cm = el.querySelector('.cm-content');
            const lines = Array.from(cm.querySelectorAll('.cm-line'))
              .map(l => String(l.innerText || l.textContent || ''));
            pushPart(lines.length > 0 ? lines.join('\n') : (cm.innerText || cm.textContent || ''));
          }} else if (el.querySelector && el.querySelector('code-block, pre code, .code-block')) {{
            pushPart(serializeVisible(el));
          }} else {{
            pushPart(serializeVisible(el));
          }}
        }}
      }} catch (_) {{}}
    }}
    if (lastNode) {{
      const scope = (lastNode.closest && lastNode.closest('model-response, [data-test-id*="model-response" i], [data-test-id*="task-response" i]')) || lastNode.parentElement;
      if (scope && scope !== lastNode && scope.querySelectorAll) {{
        for (const cb of scope.querySelectorAll('code-block, pre, .code-block')) {{
          if (lastNode.contains && lastNode.contains(cb)) continue;
          if (cb.closest && cb.closest('user-query, nav, aside, bard-sidenav')) continue;
          const fenced = extractCodeFence(cb);
          if (fenced) pushPart(fenced);
        }}
      }}
    }}
    return parts.join('\n\n');
  }};
  const canvasText = extractCanvasArtifacts();
  if (canvasText) {{
    text = text ? (text + '\n\n' + canvasText) : canvasText;
  }}
  // Task mode active progress indicator guard (only when no completion button is displayed).
  const hasDoneBtn = queryAllDeep('button, [role="button"]')
    .filter(el => isNotHidden(el) && !el.closest('nav, aside, bard-sidenav, model-response, user-query'))
    .some(el => {{
      const t = String(el.innerText || el.getAttribute('aria-label') || '').trim().toLowerCase();
      return t === '完成' || t === 'done';
    }});
  const taskRunning = !hasDoneBtn && queryAllDeep('model-response [role="progressbar"], model-response mat-progress-bar, [data-test-id*="task-running" i]')
    .some(el => isNotHidden(el) && !el.closest('user-query, nav, aside, bard-sidenav'));
  const driveLinks = [];
  const seenDrive = new Set();
  const trimTrail = (u) => String(u || '').replace(/[.,;:!?'"`*\)\]>}}。，；：！？”’）】」』、》]+$/g, '');
  const unwrapDrive = (raw) => {{
    let s = trimTrail(raw);
    if (!s) return null;
    try {{
      const parsed = new URL(s, location.href);
      const h = parsed.hostname.toLowerCase();
      if ((h === 'www.google.com' || h === 'google.com') && parsed.pathname === '/url') {{
        const inner = parsed.searchParams.get('q') || parsed.searchParams.get('url') || '';
        if (inner) return unwrapDrive(inner);
      }}
      if (h === 'drive.google.com' || h === 'docs.google.com' || h === 'drive.usercontent.google.com') {{
        return trimTrail(parsed.href);
      }}
    }} catch (_) {{}}
    return null;
  }};
  const addDrive = (raw) => {{
    const u = unwrapDrive(raw);
    if (u && !seenDrive.has(u)) {{ seenDrive.add(u); driveLinks.push(u); }}
  }};
  const driveRe = /https?:\/\/(?:(?:drive|docs)\.google\.com|drive\.usercontent\.google\.com|(?:www\.)?google\.com\/url\?)[^\s\)\]>}}"'`。，；：！？”’）】」』、》\u3040-\u30FF\u3400-\u9FFF]+/gi;
  const scanDrive = (root, visited) => {{
    if (!root || visited.has(root)) return;
    visited.add(root);
    if (root.nodeType === 1) {{
      if (root.matches && root.matches('user-query, nav, aside, bard-sidenav')) return;
      for (const attr of ['href', 'data-href', 'data-url', 'data-resource-url', 'data-link-url']) {{
        const v = root.getAttribute && root.getAttribute(attr);
        if (v) addDrive(v);
      }}
      if (root.shadowRoot) scanDrive(root.shadowRoot, visited);
    }}
    if (root.querySelectorAll) {{
      for (const el of root.querySelectorAll('a[href], [href], [data-href], [data-url], [data-resource-url], [data-link-url]')) {{
        if (el.closest && el.closest('user-query, nav, aside, bard-sidenav')) continue;
        for (const attr of ['href', 'data-href', 'data-url', 'data-resource-url', 'data-link-url']) {{
          const v = el.getAttribute && el.getAttribute(attr);
          if (v) addDrive(v);
        }}
      }}
      for (const el of root.querySelectorAll('*')) {{
        if (el.shadowRoot) scanDrive(el.shadowRoot, visited);
      }}
    }}
    const rawTxt = String(root.textContent || '');
    const hits = rawTxt.match(driveRe);
    if (hits) {{ for (const h of hits) addDrive(h); }}
  }};
  if (lastNode) {{
    const scope = (lastNode.closest && lastNode.closest('model-response, [data-test-id*="model-response" i]')) || lastNode;
    scanDrive(scope, new Set());
    if (scope !== lastNode) scanDrive(lastNode, new Set());
  }}
  const bannerText = getUiBannerText();
  const lb = bannerText.toLowerCase();
  const loginWall = url.includes('accounts.google.com')
    || url.includes('/ServiceLogin')
    || ((!!findSignInControl() || !!findGuestBanner()) && !findAccountControl());
  const challengeWall = !!document.querySelector('iframe[src*="recaptcha"], iframe[src*="challenge"], #captcha-form')
    || lb.includes('unusual traffic') || lb.includes('verify it\'s you')
    || bannerText.includes('异常流量') || bannerText.includes('验证您的身份');
  const rateLimited = lb.includes('too many requests') || lb.includes('you\'ve reached your limit')
    || bannerText.includes('请求过于频繁') || bannerText.includes('已达上限');
  return JSON.stringify({{
    url,
    remote_id: extractRemoteId(url),
    generating: !!(stop || taskRunning),
    response_count: resps.nodes.length,
    text,
    drive_links: driveLinks,
    login_wall: loginWall,
    challenge_wall: challengeWall,
    rate_limited: rateLimited
  }});
}})()"#
    )
}

/// Step 1 of remote conversation deletion: locate sidebar item for `remote_id`, hover it,
/// and click its overflow action menu button.
pub fn js_open_delete_menu(remote_id: &str) -> String {
    let rid = js_str(remote_id);
    format!(
        r#"(() => {{
  const rid = {rid};
  function isVisible(el) {{
    if (!el) return false;
    const r = el.getBoundingClientRect();
    return r.width > 2 && r.height > 2 && getComputedStyle(el).display !== 'none';
  }}
  function escapeRegex(s) {{
    return String(s).replace(/[.*+?^${{}}()|[\]\\]/g, '\\$&');
  }}
  const re = new RegExp('/(?:app|agent|tasks?)/' + escapeRegex(rid) + '(?:[/?#]|$)');
  const links = document.querySelectorAll('a[href*="/app/"], a[href*="/agent/"], a[href*="/task"]');
  let target = null;
  for (const a of links) {{
    if (re.test(a.getAttribute('href') || '')) {{ target = a; break; }}
  }}
  if (!target) {{
    return JSON.stringify({{ ok: false, error: 'sidebar item not found for remote_id ' + rid }});
  }}
  target.scrollIntoView({{ block: 'center', behavior: 'instant' }});
  const container = target.closest('[data-test-id*="conversation"], .conversation-items-container, div.conversation, li') || target.parentElement;
  if (container) {{
    container.dispatchEvent(new MouseEvent('mouseenter', {{ bubbles: true }}));
    container.dispatchEvent(new MouseEvent('mouseover', {{ bubbles: true }}));
    const btns = container.querySelectorAll('button');
    for (const b of btns) {{
      if (!isVisible(b) || target.contains(b)) continue;
      const lbl = ((b.getAttribute('aria-label') || '') + ' ' + (b.getAttribute('mattooltip') || '') + ' ' + (b.getAttribute('data-test-id') || '') + ' ' + (b.innerText || '')).toLowerCase();
      if (lbl.includes('more') || lbl.includes('options') || lbl.includes('actions-menu') || lbl.includes('更多') || lbl.includes('选项') || lbl.includes('菜单')) {{
        b.click();
        return JSON.stringify({{ ok: true, step: 'menu_opened' }});
      }}
    }}
  }}
  return JSON.stringify({{ ok: false, error: 'action menu button not found next to sidebar item' }});
}})()"#
    )
}

/// Step 2: click "Delete" / "删除" inside the open menu overlay.
pub fn js_click_delete_option() -> String {
    r#"(() => {
  function isVisible(el) {
    if (!el) return false;
    const r = el.getBoundingClientRect();
    return r.width > 2 && r.height > 2 && getComputedStyle(el).display !== 'none';
  }
  const items = document.querySelectorAll('.cdk-overlay-pane [role="menuitem"], .cdk-overlay-pane button, [role="menu"] [role="menuitem"], mat-menu-panel button, mat-menu-item');
  for (const el of items) {
    if (!isVisible(el)) continue;
    const t = (el.innerText || el.getAttribute('aria-label') || '').trim().toLowerCase();
    if (t === 'delete' || t === 'delete chat' || t === '删除' || t === '删除对话') {
      el.click();
      return JSON.stringify({ ok: true, step: 'delete_clicked' });
    }
  }
  return JSON.stringify({ ok: false, error: 'delete menu option not found' });
})()"#
        .to_string()
}

/// Step 3: confirm deletion in modal dialog and report confirmation clicked.
pub fn js_confirm_delete_dialog() -> String {
    r#"(() => {
  function isVisible(el) {
    if (!el) return false;
    const r = el.getBoundingClientRect();
    return r.width > 2 && r.height > 2 && getComputedStyle(el).display !== 'none';
  }
  const dialogs = document.querySelectorAll('[role="dialog"], mat-dialog-container, .cdk-overlay-pane');
  for (const d of dialogs) {
    if (!isVisible(d)) continue;
    const btns = d.querySelectorAll('button');
    for (const b of btns) {
      if (!isVisible(b)) continue;
      const t = (b.innerText || b.getAttribute('aria-label') || '').trim().toLowerCase();
      if (t === 'delete' || t === 'confirm' || t === '删除' || t === '确认' || t === '确定') {
        b.click();
        return JSON.stringify({ ok: true, step: 'confirmed' });
      }
    }
  }
  return JSON.stringify({ ok: false, error: 'delete confirmation button not found' });
})()"#
        .to_string()
}

/// Step 4: verify the remote conversation link disappeared from the visible sidebar.
pub fn js_verify_chat_deleted(remote_id: &str) -> String {
    let rid = js_str(remote_id);
    format!(
        r#"(() => {{
  const rid = {rid};
  function escapeRegex(s) {{
    return String(s).replace(/[.*+?^${{}}()|[\]\\]/g, '\\$&');
  }}
  function isAttachedVisible(el) {{
    if (!el || !el.isConnected) return false;
    const st = getComputedStyle(el);
    if (st.display === 'none' || st.visibility === 'hidden') return false;
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  }}
  const re = new RegExp('/(?:app|agent|tasks?)/' + escapeRegex(rid) + '(?:[/?#]|$)');
  const links = document.querySelectorAll('a[href*="/app/"], a[href*="/agent/"], a[href*="/task"]');
  for (const a of links) {{
    if (re.test(a.getAttribute('href') || '') && isAttachedVisible(a)) {{
      return JSON.stringify({{ deleted: false }});
    }}
  }}
  return JSON.stringify({{ deleted: true }});
}})()"#
    )
}

/// Start an asynchronous same-origin `fetch()` inside the embedded WebView2 `"__drive__"` tab
/// (shares cookies + WinINET proxy; stores result in `globalThis[reqKey]` for polling).
pub fn js_start_drive_fetch(req_id: &str, export_url: &str) -> String {
    let key = js_str(&format!("__gwm_dl_{req_id}"));
    let url_lit = js_str(export_url);
    format!(
        r#"(() => {{
  const key = {key};
  const targetUrl = {url_lit};
  globalThis[key] = {{ status: 'pending' }};
  fetch(targetUrl, {{ credentials: 'include', redirect: 'follow' }})
    .then(async resp => {{
      const finalUrl = String(resp.url || targetUrl);
      if (/accounts\.google\.com/i.test(finalUrl)) {{
        globalThis[key] = {{ status: 'error', error: 'Google sign-in required in embedded browser' }};
        return;
      }}
      if (!resp.ok) {{
        globalThis[key] = {{ status: 'error', error: 'HTTP ' + resp.status + ' fetching ' + targetUrl }};
        return;
      }}
      const ct = String(resp.headers.get('content-type') || '');
      const cd = String(resp.headers.get('content-disposition') || '');
      const buf = new Uint8Array(await resp.arrayBuffer());
      if (buf.length > 16 * 1024 * 1024) {{
        globalThis[key] = {{ status: 'error', error: 'file exceeds 16 MB inline WebView2 limit (' + buf.length + ' bytes)' }};
        return;
      }}
      let bin = '';
      const chunk = 0x8000;
      for (let i = 0; i < buf.length; i += chunk) {{
        bin += String.fromCharCode.apply(null, buf.subarray(i, i + chunk));
      }}
      const b64 = btoa(bin);
      const title = String(document.title || '').replace(/\s*-\s*Google\s+(?:Docs|Sheets|Slides|Drive|文档|表格|幻灯片|云端硬盘).*$/i, '').trim();
      globalThis[key] = {{
        status: 'done',
        final_url: finalUrl,
        content_type: ct,
        content_disposition: cd,
        title,
        size: buf.length,
        base64: b64
      }};
    }})
    .catch(err => {{
      globalThis[key] = {{ status: 'error', error: String(err && err.message ? err.message : err) }};
    }});
  return JSON.stringify({{ started: true }});
}})()"#
    )
}

/// Poll and immediately clear the completed fetch slot created by `js_start_drive_fetch`.
pub fn js_poll_drive_fetch(req_id: &str) -> String {
    let key = js_str(&format!("__gwm_dl_{req_id}"));
    format!(
        r#"(() => {{
  const key = {key};
  const slot = globalThis[key];
  if (!slot) return JSON.stringify({{ status: 'error', error: 'fetch slot missing' }});
  if (slot.status === 'pending') return JSON.stringify({{ status: 'pending' }});
  delete globalThis[key];
  return JSON.stringify(slot);
}})()"#
    )
}

/// Fallback visible-DOM extraction from a same-origin Google Docs `/mobilebasic` or Sheets `/htmlview` page
/// if `/export` hits a cross-origin redirect CORS restriction.
pub fn js_read_gdoc_fallback() -> String {
    r#"(() => {
  const url = String(location.href || '');
  if (/accounts\.google\.com/i.test(url)) {
    return JSON.stringify({ ok: false, error: 'Google sign-in required in embedded browser' });
  }
  const title = String(document.title || '').replace(/\s*-\s*Google\s+(?:Docs|Sheets|Slides|Drive|文档|表格|幻灯片|云端硬盘).*$/i, '').trim();
  const root = document.querySelector('#contents, .doc-content, main, [role="main"]') || document.body;
  const hasPre = !!(root && root.querySelector && root.querySelector('pre, table'));
  const serialize = (node) => {
    if (!node) return '';
    if (node.nodeType === 3) return node.nodeValue || '';
    if (node.nodeType !== 1) return '';
    const tag = (node.tagName || '').toUpperCase();
    if (tag === 'SCRIPT' || tag === 'STYLE' || tag === 'NOSCRIPT') return '';
    if (tag === 'BR') return '\n';
    if (tag === 'PRE') {
      const code = String(node.textContent || '').replace(/\r\n/g, '\n').replace(/\n+$/, '');
      const trimmedCode = code.trim();
      // Avoid double-wrapping when the Docs <pre> block already contains triple-backtick fences.
      if (trimmedCode.startsWith('```') && trimmedCode.endsWith('```') && trimmedCode.length >= 6) {
        return '\n' + code + '\n';
      }
      return '\n```\n' + code + '\n```\n';
    }
    if (tag === 'TABLE') {
      const rows = Array.from(node.querySelectorAll('tr'));
      if (!rows.length) return '';
      let tbl = '';
      rows.forEach((tr, idx) => {
        const cells = Array.from(tr.querySelectorAll('td, th')).map(c =>
          String(c.innerText || c.textContent || '').replace(/\s+/g, ' ').trim()
        );
        if (!cells.length) return;
        tbl += '| ' + cells.join(' | ') + ' |\n';
        if (idx === 0) {
          tbl += '| ' + cells.map(() => '---').join(' | ') + ' |\n';
        }
      });
      return '\n' + tbl + '\n';
    }
    if (tag === 'TR') {
      const cells = Array.from(node.querySelectorAll('td, th')).map(c => String(c.innerText || c.textContent || '').replace(/\s+/g, ' ').trim());
      return '| ' + cells.join(' | ') + ' |\n';
    }
    let out = '';
    for (const c of node.childNodes || []) out += serialize(c);
    if (/^(P|DIV|LI|H[1-6]|BLOCKQUOTE|TABLE)$/.test(tag) && out && !out.endsWith('\n')) out += '\n';
    return out;
  };
  const text = root
    ? (hasPre ? serialize(root) : String(root.innerText || root.textContent || '')).trim()
    : '';
  if (!text) return JSON.stringify({ ok: false, error: 'document page appears empty or still loading' });
  return JSON.stringify({ ok: true, url, title, text });
})()"#
        .to_string()
}

/// Count visible attachment preview chips/thumbnails inside Gemini Web's composer region.
pub fn js_count_attachments(
    overrides: &SelectorOverrides,
    expected_filename: Option<&str>,
) -> String {
    let ov = selector_arrays_js(overrides);
    let exp_lit = expected_filename
        .map(js_str)
        .unwrap_or_else(|| "null".to_string());
    format!(
        r#"(() => {{
  {ov}
  {COMMON_HELPERS}
  const expectedName = {exp_lit};
  const expLower = expectedName ? String(expectedName).trim().toLowerCase() : '';
  const excluded = 'model-response, user-query, nav, aside, bard-sidenav, header';
  const sels = [
    'uploader-file-preview',
    'uploader-file-preview-container',
    'uploader-file-preview-list > *',
    'file-preview',
    'image-preview',
    '.file-preview',
    '.attachment-preview',
    '[data-test-id*="file-preview" i]',
    '[data-test-id*="image-preview" i]',
    '[data-test-id*="attachment-chip" i]',
    '[data-test-id*="uploaded-file" i]',
    '[class*="file-preview" i]',
    '[class*="image-preview" i]',
    '[class*="attachment-preview" i]',
    '[class*="attachment-chip" i]',
    '[class*="file-chip" i]',
    'input-area-v2 img[src^="blob:"]',
    'input-area-v2 img[src^="data:image/"]',
    'img[src^="blob:"]',
    'img[src^="data:image/"]',
    'button[aria-label*="Remove file" i]',
    'button[aria-label*="Remove image" i]',
    'button[aria-label*="Remove attachment" i]',
    'button[aria-label*="Cancel upload" i]',
    'button[aria-label*="取消上传"]',
    'button[aria-label*="移除"]',
    'button[aria-label*="删除附件"]',
    'button[aria-label*="删除文件"]',
    'button[aria-label*="删除图片"]'
  ];
  const matchedSet = new Set();
  for (const sel of sels) {{
    try {{
      for (const el of queryAllDeep(sel)) {{
        if (el.closest && el.closest(excluded)) continue;
        if (isNotHidden(el)) matchedSet.add(el);
      }}
    }} catch (_) {{}}
  }}
  // Deduplicate ancestor/descendant preview nodes so each logical attachment chip counts as 1.
  const topNodes = [];
  for (const el of matchedSet) {{
    let hasMatchedAncestor = false;
    let p = el.parentElement;
    while (p) {{
      if (matchedSet.has(p)) {{ hasMatchedAncestor = true; break; }}
      p = p.parentElement;
    }}
    if (!hasMatchedAncestor) topNodes.push(el);
  }}
  let matchedFilename = false;
  if (expLower) {{
    for (const el of topNodes) {{
      const blob = [
        el.innerText || el.textContent || '',
        el.getAttribute && (el.getAttribute('title') || ''),
        el.getAttribute && (el.getAttribute('alt') || ''),
        el.getAttribute && (el.getAttribute('aria-label') || '')
      ].join(' ').toLowerCase();
      if (blob.includes(expLower)) {{ matchedFilename = true; break; }}
      if (el.querySelectorAll) {{
        for (const sub of el.querySelectorAll('[title], [alt], [aria-label]')) {{
          const s = [sub.getAttribute('title') || '', sub.getAttribute('alt') || '', sub.getAttribute('aria-label') || ''].join(' ').toLowerCase();
          if (s.includes(expLower)) {{ matchedFilename = true; break; }}
        }}
        if (matchedFilename) break;
      }}
    }}
  }}
  const busy = queryAllDeep('[role="progressbar"], mat-progress-bar, mat-spinner, mat-progress-spinner, [class*="uploading" i], [class*="upload-progress" i], [aria-busy="true"], [data-test-id*="upload-progress" i]')
    .some(el => isNotHidden(el) && !(el.closest && el.closest(excluded)));
  let uploadError = null;
  const errWords = ['failed to upload', 'unable to upload', "can't upload", 'file limit', 'maximum', '上传失败', '无法上传', '超出限制', '最多'];
  for (const toast of queryAllDeep('mat-snack-bar-container, [role="alert"], .error-banner')) {{
    if (!isVisible(toast)) continue;
    const raw = String(toast.innerText || toast.textContent || '').replace(/\s+/g, ' ').trim();
    const low = raw.toLowerCase();
    if (raw && errWords.some(w => low.includes(w))) {{
      uploadError = raw.slice(0, 160);
      break;
    }}
  }}
  const send = findSendBtn();
  const sendReady = !!(send && !send.el.disabled && send.el.getAttribute('aria-disabled') !== 'true');
  return JSON.stringify({{
    count: topNodes.length,
    busy,
    send_ready: sendReady,
    matched_filename: matchedFilename,
    upload_error: uploadError
  }});
}})()"#
    )
}

/// Inject a local or Drive-fetched file/image directly into Gemini Web's composer via:
/// - `tier = "paste"`: real `ClipboardEvent('paste', { clipboardData: dt })` (primary, zero OS clipboard clobbering)
/// - `tier = "drop"`: `DragEvent('drop', { dataTransfer: dt })` on composer container
/// - `tier = "file_input"`: assigns `dt.files` to composer `<input type="file">` + `change` event
pub fn js_attach_file(
    overrides: &SelectorOverrides,
    filename: &str,
    mime_type: &str,
    base64: &str,
    tier: &str,
) -> String {
    let ov = selector_arrays_js(overrides);
    let name_lit = js_str(filename);
    let mime_lit = js_str(mime_type);
    let b64_lit = js_str(base64);
    let tier_lit = js_str(tier);
    format!(
        r#"(() => {{
  {ov}
  {COMMON_HELPERS}
  const hit = findInput();
  if (!hit) return JSON.stringify({{ ok: false, error: 'prompt input not found' }});
  const el = hit.el;
  const filename = {name_lit};
  const mimeType = {mime_lit};
  const tier = {tier_lit};
  const binStr = atob({b64_lit});
  const bytes = new Uint8Array(binStr.length);
  for (let i = 0; i < binStr.length; i++) bytes[i] = binStr.charCodeAt(i);
  const file = new File([bytes], filename, {{ type: mimeType, lastModified: Date.now() }});
  const dt = new DataTransfer();
  dt.items.add(file);

  el.focus();
  if (tier === 'paste') {{
    const ev = new ClipboardEvent('paste', {{
      clipboardData: dt,
      bubbles: true,
      cancelable: true
    }});
    try {{
      if (!ev.clipboardData || ev.clipboardData.files.length === 0) {{
        Object.defineProperty(ev, 'clipboardData', {{ value: dt, configurable: true }});
      }}
    }} catch (_) {{}}
    el.dispatchEvent(ev);
    return JSON.stringify({{ ok: true, method: 'clipboard_paste' }});
  }}
  if (tier === 'drop') {{
    const target = el.closest('input-area-v2, uploader, .input-area-container, rich-textarea, form') || el.parentElement || el;
    target.dispatchEvent(new DragEvent('dragenter', {{ dataTransfer: dt, bubbles: true, cancelable: true }}));
    target.dispatchEvent(new DragEvent('dragover', {{ dataTransfer: dt, bubbles: true, cancelable: true }}));
    target.dispatchEvent(new DragEvent('drop', {{ dataTransfer: dt, bubbles: true, cancelable: true }}));
    return JSON.stringify({{ ok: true, method: 'drop_event' }});
  }}
  if (tier === 'file_input') {{
    const inputs = queryAllDeep('input[type="file"]')
      .filter(n => !n.closest('model-response, user-query, nav, aside, bard-sidenav'));
    const isImg = mimeType.startsWith('image/');
    const chosen = inputs.find(n => {{
      const acc = String(n.getAttribute('accept') || '').toLowerCase();
      if (!acc) return true;
      return isImg ? acc.includes('image') || acc.includes('*/*') : !acc.startsWith('image/') || acc.includes('*/*');
    }}) || inputs[0];
    if (!chosen) return JSON.stringify({{ ok: false, error: 'no file input element available' }});
    try {{ chosen.value = ''; }} catch (_) {{}}
    chosen.files = dt.files;
    chosen.dispatchEvent(new Event('input', {{ bubbles: true }}));
    chosen.dispatchEvent(new Event('change', {{ bubbles: true }}));
    return JSON.stringify({{ ok: true, method: 'file_input' }});
  }}
  return JSON.stringify({{ ok: false, error: 'unknown attach tier: ' + tier }});
}})()"#
    )
}

const ANGULAR_SET_VALUE_HELPER: &str = r#"
function setAngularValue(el, val) {
  if (!el) return false;
  el.scrollIntoView({ block: 'center', behavior: 'instant' });
  el.focus();
  const text = String(val ?? '');
  if (el.tagName === 'TEXTAREA') {
    const proto = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value');
    if (proto && proto.set) proto.set.call(el, text);
    else el.value = text;
    el.dispatchEvent(new InputEvent('input', { bubbles: true, data: text, inputType: 'insertText' }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
    el.dispatchEvent(new Event('blur', { bubbles: true }));
    return true;
  }
  if (el.tagName === 'INPUT') {
    const proto = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value');
    if (proto && proto.set) proto.set.call(el, text);
    else el.value = text;
    el.dispatchEvent(new InputEvent('input', { bubbles: true, data: text, inputType: 'insertText' }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
    el.dispatchEvent(new Event('blur', { bubbles: true }));
    return true;
  }
  if (el.isContentEditable) {
    const sel = window.getSelection();
    const range = document.createRange();
    range.selectNodeContents(el);
    sel.removeAllRanges();
    sel.addRange(range);
    document.execCommand('delete', false, null);
    let pasted = false;
    try {
      const dt = new DataTransfer();
      dt.setData('text/plain', text);
      const ev = new ClipboardEvent('paste', { clipboardData: dt, bubbles: true, cancelable: true });
      el.dispatchEvent(ev);
      pasted = (el.innerText || el.textContent || '').trim().length > 0 || text.length === 0;
    } catch (_) {}
    if (!pasted) {
      document.execCommand('insertText', false, text);
    }
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
    el.dispatchEvent(new Event('blur', { bubbles: true }));
    return true;
  }
  return false;
}
function labelForField(el) {
  const parts = [];
  if (el.getAttribute('aria-label')) parts.push(el.getAttribute('aria-label'));
  if (el.getAttribute('placeholder')) parts.push(el.getAttribute('placeholder'));
  if (el.getAttribute('data-placeholder')) parts.push(el.getAttribute('data-placeholder'));
  if (el.getAttribute('name')) parts.push(el.getAttribute('name'));
  if (el.id) {
    const lbl = document.querySelector('label[for="' + el.id.replace(/"/g, '\\"') + '"]');
    if (lbl) parts.push(lbl.innerText || lbl.textContent || '');
  }
  const wrap = el.closest('mat-form-field, label, [role="group"], .form-field, .field');
  if (wrap) {
    const ml = wrap.querySelector('mat-label, label, .label, .field-label');
    if (ml) parts.push(ml.innerText || ml.textContent || '');
  }
  return parts.join(' ').replace(/\s+/g, ' ').trim().toLowerCase();
}
function isCustomizeWall() {
  const url = String(location.href || '');
  const isAccounts = url.includes('accounts.google.com') || url.includes('/ServiceLogin');
  const txt = document.body ? (document.body.innerText || '').slice(0, 3000) : '';
  const lower = txt.toLowerCase();
  const signIn = !!(typeof findSignInControl === 'function' ? findSignInControl() : null);
  const acct = !!(typeof findAccountControl === 'function' ? findAccountControl() : null);
  const loginWall = isAccounts || (signIn && !acct);
  const challengeWall = !!document.querySelector('iframe[src*="recaptcha"], iframe[src*="challenge"], #captcha-form')
    || lower.includes("verify it's you") || lower.includes('unusual traffic')
    || txt.includes('异常流量') || txt.includes('验证您的身份');
  return { loginWall, challengeWall, url };
}
"#;

/// Type `@<skill_name>` at the end of the composer WITHOUT clearing existing content,
/// triggering Gemini Web's `@` mention autocomplete dropdown.
pub fn js_type_skill_mention(overrides: &SelectorOverrides, skill_name: &str) -> String {
    let ov = selector_arrays_js(overrides);
    let clean = skill_name.trim().trim_start_matches('@').trim();
    let mention_lit = js_str(&format!("@{clean}"));
    format!(
        r#"(() => {{
  {ov}
  {COMMON_HELPERS}
  const hit = findInput();
  if (!hit) return JSON.stringify({{ ok: false, error: 'prompt input not found' }});
  const el = hit.el;
  el.scrollIntoView({{ block: 'center', behavior: 'instant' }});
  el.focus();
  const mention = {mention_lit};
  const existing = readComposerText(el);
  const prefix = (existing.length > 0 && !/\s$/.test(existing)) ? ' ' : '';
  const toInsert = prefix + mention;
  if (el.tagName === 'TEXTAREA' || el.tagName === 'INPUT') {{
    const pos = el.value.length;
    el.selectionStart = el.selectionEnd = pos;
    el.dispatchEvent(new KeyboardEvent('keydown', {{ key: '@', code: 'Digit2', shiftKey: true, bubbles: true, cancelable: true }}));
    el.value = el.value + toInsert;
    el.selectionStart = el.selectionEnd = el.value.length;
    el.dispatchEvent(new InputEvent('input', {{ bubbles: true, data: toInsert, inputType: 'insertText' }}));
    el.dispatchEvent(new KeyboardEvent('keyup', {{ key: '@', code: 'Digit2', shiftKey: true, bubbles: true }}));
  }} else {{
    const sel = window.getSelection();
    const range = document.createRange();
    range.selectNodeContents(el);
    range.collapse(false);
    sel.removeAllRanges();
    sel.addRange(range);
    el.dispatchEvent(new KeyboardEvent('keydown', {{ key: '@', code: 'Digit2', shiftKey: true, bubbles: true, cancelable: true }}));
    document.execCommand('insertText', false, toInsert);
    el.dispatchEvent(new InputEvent('input', {{ bubbles: true, data: toInsert, inputType: 'insertText' }}));
    el.dispatchEvent(new KeyboardEvent('keyup', {{ key: '@', code: 'Digit2', shiftKey: true, bubbles: true }}));
  }}
  return JSON.stringify({{ ok: true, inserted: toInsert }});
}})()"#
    )
}

/// Click the matching item inside Gemini Web's `@` mention popup for `skill_name`.
pub fn js_pick_skill_mention(overrides: &SelectorOverrides, skill_name: &str) -> String {
    let ov = selector_arrays_js(overrides);
    let clean = skill_name.trim().trim_start_matches('@').trim();
    let target_lit = js_str(clean);
    format!(
        r#"(() => {{
  {ov}
  {COMMON_HELPERS}
  {ANGULAR_SET_VALUE_HELPER}
  const target = String({target_lit} || '').trim().toLowerCase();
  const sels = [
    '.cdk-overlay-pane [role="option"]',
    '.cdk-overlay-pane [role="menuitem"]',
    '.cdk-overlay-pane mat-option',
    '[role="listbox"] [role="option"]',
    '[role="listbox"] button',
    '[data-test-id*="mention" i] [role="option"]',
    '[data-test-id*="mention" i] button',
    '[data-test-id*="skill" i]',
    '[data-test-id*="extension" i]',
    'at-mention-menu button',
    'at-mention-menu [role="option"]'
  ];
  const seen = new Set();
  const items = [];
  for (const sel of sels) {{
    try {{
      document.querySelectorAll(sel).forEach(el => {{
        if (!seen.has(el) && isVisible(el) && !el.closest('model-response, user-query, nav, aside')) {{
          seen.add(el);
          items.push(el);
        }}
      }});
    }} catch (_) {{}}
  }}
  const available = items.map(el => String(el.innerText || el.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim().slice(0, 64)).filter(Boolean);
  let best = null;
  for (const el of items) {{
    const raw = String(el.innerText || el.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim();
    const firstLine = String(el.innerText || '').split('\n')[0].trim().toLowerCase();
    const rl = raw.toLowerCase();
    let score = -1;
    if (firstLine === target || rl === target || firstLine === '@' + target) score = 300;
    else if (firstLine.startsWith(target) || rl.startsWith(target)) score = 200;
    else if (rl.includes(target)) score = 100;
    if (score > 0 && (!best || score > best.score)) {{
      best = {{ el, label: raw.slice(0, 80), score }};
    }}
  }}
  if (best) {{
    clickMouse(best.el);
    return JSON.stringify({{ matched: true, matched_label: best.label, available: available.slice(0, 15) }});
  }}
  return JSON.stringify({{ matched: false, matched_label: null, available: available.slice(0, 15) }});
}})()"#
    )
}

/// Move caret to the end of the composer and append a space separator if needed so
/// subsequent pasted prompt text does NOT clear `@skill` mention chips.
pub fn js_append_composer_separator(overrides: &SelectorOverrides) -> String {
    let ov = selector_arrays_js(overrides);
    format!(
        r#"(() => {{
  {ov}
  {COMMON_HELPERS}
  const hit = findInput();
  if (!hit) return JSON.stringify({{ ok: false, error: 'prompt input not found' }});
  const el = hit.el;
  el.focus();
  const txt = readComposerText(el);
  const needsSpace = txt.length > 0 && !/\s$/.test(txt);
  if (el.tagName === 'TEXTAREA' || el.tagName === 'INPUT') {{
    if (needsSpace) el.value = el.value + ' ';
    el.selectionStart = el.selectionEnd = el.value.length;
    if (needsSpace) el.dispatchEvent(new InputEvent('input', {{ bubbles: true, data: ' ', inputType: 'insertText' }}));
  }} else {{
    const sel = window.getSelection();
    const range = document.createRange();
    range.selectNodeContents(el);
    range.collapse(false);
    sel.removeAllRanges();
    sel.addRange(range);
    if (needsSpace) document.execCommand('insertText', false, ' ');
  }}
  return JSON.stringify({{ ok: true, added_space: needsSpace }});
}})()"#
    )
}

/// Scrape skills listed on `https://gemini.google.com/customize/skills`.
pub fn js_list_skills(query: Option<&str>, installed_only: bool) -> String {
    let q_lit = query.map(js_str).unwrap_or_else(|| "null".into());
    format!(
        r#"(() => {{
  {COMMON_HELPERS}
  const OV = {{ input: [], send: [], stop: [], resp: [], mode: [], newChat: [] }};
  {ANGULAR_SET_VALUE_HELPER}
  const w = isCustomizeWall();
  if (w.loginWall || w.challengeWall) {{
    return JSON.stringify({{
      ok: false, login_wall: w.loginWall, challenge_wall: w.challengeWall,
      url: w.url, skills: [], diagnostic_note: w.loginWall ? 'login required' : 'challenge required'
    }});
  }}
  const q = {q_lit};
  const ql = q ? String(q).trim().toLowerCase() : null;
  const installedOnly = {installed_only};

  // Walk headings and skill card containers in document order so we know which section each card belongs to.
  let currentSection = 'unknown';
  let currentInstalled = false;
  const skills = [];
  const seenNames = new Set();
  const ignoreTexts = new Set(['发现', '关联应用', 'skill', 'skills', '完成', 'done', '创建', 'create', '使用 gemini 创建', '手动创建', '上传', '搜索', 'search', '了解详情', 'learn more', 'agent', '发起新对话', '库', '已安排', '自定义', '更多', 'more_horiz', 'more_vert', 'add', 'add_2', 'arrow_drop_down']);

  function stripIconTokens(s) {{
    return String(s || '')
      .replace(/^(?:add_2|add|edit|description|article|extension|spark|auto_awesome)\s+/i, '')
      .replace(/\s*(?:more_horiz|more_vert|add_2|add|check|info|arrow_drop_down|expand_more|chevron_right|⋮|\+|ⓘ)\s*$/gi, '')
      .trim();
  }}
  function isActionButton(b) {{
    if (!b) return false;
    const t = String(b.innerText || b.textContent || '').trim().toLowerCase();
    const aria = String(b.getAttribute('aria-label') || '').trim().toLowerCase();
    return t === 'more_horiz' || t === 'more_vert' || t === 'add' || t === 'add_2' || t === '⋮' || t === '+'
      || aria.includes('更多') || aria.includes('more') || aria.includes('选项') || aria.includes('option')
      || aria.includes('添加') || aria.includes('add') || aria.includes('install');
  }}
  function isAddActionButton(b) {{
    if (!b) return false;
    const t = String(b.innerText || b.textContent || '').trim().toLowerCase();
    const aria = String(b.getAttribute('aria-label') || '').trim().toLowerCase();
    return t === 'add' || t === 'add_2' || t === '+' || aria.includes('添加') || aria.includes('add') || aria.includes('install');
  }}
  function sectionForElement(el) {{
    // Walk preceding headings in document order.
    let sec = 'unknown';
    let inst = false;
    const headings = document.querySelectorAll('h1, h2, h3, h4, [role="heading"], [class*="section-title" i], [class*="header" i]');
    for (const h of headings) {{
      if (isInSidebarOrHeader(h)) continue;
      const pos = h.compareDocumentPosition(el);
      if (pos & Node.DOCUMENT_POSITION_FOLLOWING) {{
        const ht = String(h.innerText || '').trim();
        const hl = ht.toLowerCase();
        if (ht.includes('已安装') || hl.includes('installed')) {{ sec = 'installed'; inst = true; }}
        else if (ht.startsWith('全部') || hl.startsWith('all')) {{ sec = 'all'; inst = false; }}
      }}
    }}
    return {{ sec, inst }};
  }}
  function isInSidebarOrHeader(el) {{
    return !!el.closest('nav, aside, bard-sidenav, [role="banner"], header, .mat-mdc-menu-panel, .cdk-overlay-pane');
  }}
  function pushSkillCandidate(el, nameRaw, descRaw, installedHint, sectionHint) {{
    const name = stripIconTokens(nameRaw);
    const desc = stripIconTokens(descRaw);
    if (!name || name.length > 80) return;
    const nl = name.toLowerCase();
    if (ignoreTexts.has(nl) || nl.startsWith('gem 已迁移') || nl.startsWith('添加或创建') || nl.startsWith('已安装') || nl.startsWith('全部') || nl === 'more_horiz' || nl === 'more_vert') return;
    if (seenNames.has(nl)) return;
    seenNames.add(nl);
    const secInfo = sectionHint ? {{ sec: sectionHint, inst: installedHint }} : sectionForElement(el);
    const installed = secInfo.sec === 'installed' ? true : installedHint;
    const link = el.tagName === 'A' ? el : (el.querySelector ? el.querySelector('a[href]') : null);
    const url = link ? link.href : null;
    if (installedOnly && !installed) return;
    if (ql && !nl.includes(ql) && !desc.toLowerCase().includes(ql)) return;
    skills.push({{ name, description: desc.slice(0, 240), installed, section: secInfo.sec, url }});
  }}

  // Strategy 1 (live Gemini Web /customize/skills DOM): content buttons formatted as `"Name, Description"`
  // paired with a sibling `more_horiz` / `error` / `add` button in the same row container.
  const skillSkip = new Set(['发现', '关联应用', 'skill', 'skills', '自定义', 'custom', '完成', 'done', '创建', 'create', '了解详情', 'learn more', '以后再说', 'not now', '查看', 'view', 'error', 'more_horiz', 'more_vert', 'add', 'add_2']);
  const mainBtns = Array.from(document.querySelectorAll('button, a, [role="button"]'))
    .filter(b => isVisible(b) && !isInSidebarOrHeader(b));
  for (const b of mainBtns) {{
    const raw = String(b.innerText || b.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim();
    const clean = stripIconTokens(raw);
    if (!clean || clean.length < 2) continue;
    const cl = clean.toLowerCase();
    if (skillSkip.has(cl) || cl.startsWith('创建') || cl.startsWith('create')) continue;
    const commaIdx = clean.indexOf(', ');
    const row = b.parentElement || b;
    const sibBtns = Array.from(row.querySelectorAll('button')).filter(x => x !== b);
    const hasRowAction = sibBtns.some(isActionButton);
    if (commaIdx > 0 && commaIdx <= 80 && (hasRowAction || clean.length > 6)) {{
      const name = clean.slice(0, commaIdx).trim();
      const desc = clean.slice(commaIdx + 2).trim();
      const hasAdd = sibBtns.some(isAddActionButton);
      const secInfo = sectionForElement(b);
      const inst = secInfo.sec === 'installed' ? true : !hasAdd;
      pushSkillCandidate(row, name, desc, inst, secInfo.sec);
    }} else if (hasRowAction && clean.length <= 80) {{
      const hasAdd = sibBtns.some(isAddActionButton);
      const secInfo = sectionForElement(b);
      const inst = secInfo.sec === 'installed' ? true : !hasAdd;
      pushSkillCandidate(row, clean, '', inst, secInfo.sec);
    }}
  }}

  // Strategy 2: pair action buttons with row container text if Strategy 1 found nothing.
  if (skills.length === 0) {{
    const actionBtns = mainBtns.filter(isActionButton);
    for (const ab of actionBtns) {{
      const isAdd = isAddActionButton(ab);
      const row = ab.parentElement;
      if (!row) continue;
      let labelEl = ab.previousElementSibling;
      while (labelEl && /^(?:error|info|warning)$/i.test(String(labelEl.innerText || labelEl.getAttribute('aria-label') || '').trim())) {{
        labelEl = labelEl.previousElementSibling;
      }}
      let raw = labelEl ? String(labelEl.innerText || labelEl.getAttribute('aria-label') || '').trim() : '';
      if (!raw) raw = String(row.innerText || '').trim();
      const lines = raw.split('\n').map(s => s.trim()).filter(l => l && !/^(?:more_horiz|more_vert|add_2|add|check|info|error|description|article|⋮|\+|ⓘ)$/i.test(l));
      if (lines.length === 0 || lines.length > 6 || raw.length > 1500) continue;
      const secInfo = sectionForElement(ab);
      const inst = secInfo.sec === 'installed' ? true : !isAdd;
      if (lines.length === 1 && lines[0].includes(', ')) {{
        const idx = lines[0].indexOf(', ');
        pushSkillCandidate(row, lines[0].slice(0, idx), lines[0].slice(idx + 2), inst, secInfo.sec);
      }} else {{
        pushSkillCandidate(row, lines[0], lines.slice(1).join(' '), inst, secInfo.sec);
      }}
    }}
  }}

  // Strategy 2: fallback scan of cards/headings/items if Strategy 1 found nothing.
  if (skills.length === 0) {{
    const allNodes = Array.from(document.querySelectorAll('[class*="skill" i], [data-test-id*="skill" i], mat-card, li, a[href*="skill"]'))
      .filter(el => isVisible(el) && !isInSidebarOrHeader(el));
    for (const el of allNodes) {{
      const rawText = String(el.innerText || '').trim();
      const lines = rawText.split('\n').map(s => s.trim()).filter(l => l && !/^(?:more_horiz|more_vert|add_2|add|check|info|⋮|\+|ⓘ)$/i.test(l));
      if (lines.length === 0 || lines.length > 6 || rawText.length > 260) continue;
      const cardHtml = String(el.innerHTML || '').toLowerCase();
      const hasAddIcon = !!el.querySelector('button[aria-label*="添加"], button[aria-label*="add" i], button[aria-label*="install" i]')
        || cardHtml.includes('>add<') || cardHtml.includes('>add_2<');
      const secInfo = sectionForElement(el);
      pushSkillCandidate(el, lines[0], lines.slice(1).join(' '), secInfo.sec === 'installed' ? true : !hasAddIcon, secInfo.sec);
    }}
  }}

  const createBtn = Array.from(document.querySelectorAll('button')).find(b => isVisible(b) && !isInSidebarOrHeader(b) && /^(?:创建|create|新建|new)/i.test(stripIconTokens(b.innerText || b.getAttribute('aria-label') || '')));
  const availBtns = Array.from(document.querySelectorAll('button, [role="tab"]'))
    .filter(b => isVisible(b) && !isInSidebarOrHeader(b))
    .map(b => String(b.innerText || b.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim())
    .filter(Boolean)
    .slice(0, 20);
  return JSON.stringify({{
    ok: true,
    login_wall: false,
    challenge_wall: false,
    url: w.url,
    skills,
    create_button_found: !!createBtn,
    available_buttons: availBtns,
    diagnostic_note: 'Found ' + skills.length + ' skill(s) on ' + w.url
  }});
}})()"#
    )
}

/// Step 1 of creating a skill: detect whether editor inputs are already open, otherwise click `创建`/`Create`.
pub fn js_open_manual_skill_editor(upload_mode: bool) -> String {
    format!(
        r#"(() => {{
  {COMMON_HELPERS}
  const OV = {{ input: [], send: [], stop: [], resp: [], mode: [], newChat: [] }};
  {ANGULAR_SET_VALUE_HELPER}
  const w = isCustomizeWall();
  if (w.loginWall || w.challengeWall) {{
    return JSON.stringify({{ already_open: false, menu_opened: false, login_wall: w.loginWall, challenge_wall: w.challengeWall, note: w.loginWall ? 'login required' : 'challenge required' }});
  }}
  const uploadMode = {upload_mode};
  const isInMain = el => !el.closest('nav, aside, bard-sidenav');
  if (uploadMode) {{
    const fi = Array.from(document.querySelectorAll('input[type="file"]')).find(isInMain);
    if (fi) return JSON.stringify({{ already_open: true, menu_opened: false, note: 'file upload input already visible' }});
  }} else {{
    const tas = Array.from(document.querySelectorAll('textarea, [contenteditable="true"]')).filter(el => isVisible(el) && isInMain(el));
    const inps = Array.from(document.querySelectorAll('input[type="text"], input:not([type])')).filter(el => isVisible(el) && isInMain(el) && !/search|搜索/i.test(labelForField(el)));
    if (tas.length > 0 || inps.length >= 2) {{
      return JSON.stringify({{ already_open: true, menu_opened: false, note: 'skill editor form already open (inputs=' + inps.length + ', textareas=' + tas.length + ')' }});
    }}
  }}
  const btns = Array.from(document.querySelectorAll('button, [role="button"]')).filter(el => isVisible(el) && isInMain(el));
  const createBtn = btns.find(b => {{
    const t = String(b.innerText || b.getAttribute('aria-label') || '').replace(/^(?:add_2|add)\s+/i, '').replace(/\s+/g, ' ').trim();
    return /^(?:创建|create|新建|new skill|new)(\s|$|arrow_drop_down|▾|▼)/i.test(t) && !t.includes('使用 Gemini');
  }});
  if (createBtn) {{
    clickMouse(createBtn);
    return JSON.stringify({{ already_open: false, menu_opened: true, note: 'clicked create button: ' + String(createBtn.innerText || '').replace(/\s+/g, ' ').trim() }});
  }}
  return JSON.stringify({{ already_open: false, menu_opened: false, note: 'create button not found on page; url=' + w.url }});
}})()"#
    )
}

/// Step 2 of creating a skill: pick `手动创建` / `Create manually` (or `上传` / `Upload`) from the create dropdown.
pub fn js_click_skill_create_menu_item(upload_mode: bool) -> String {
    format!(
        r#"(() => {{
  {COMMON_HELPERS}
  const OV = {{ input: [], send: [], stop: [], resp: [], mode: [], newChat: [] }};
  {ANGULAR_SET_VALUE_HELPER}
  const uploadMode = {upload_mode};
  const items = Array.from(document.querySelectorAll('.cdk-overlay-pane [role="menuitem"], .cdk-overlay-pane button, .mat-mdc-menu-panel button, [role="menu"] [role="menuitem"], [role="option"]'))
    .filter(isVisible);
  const available = items.map(el => String(el.innerText || el.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim()).filter(Boolean);
  const hit = items.find(el => {{
    const t = String(el.innerText || el.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim().toLowerCase();
    if (uploadMode) return t.includes('上传') || t.includes('upload');
    return t.includes('手动创建') || t.includes('manual') || t.includes('create manually') || t.includes('scratch');
  }});
  if (hit) {{
    clickMouse(hit);
    return JSON.stringify({{ clicked: true, label: String(hit.innerText || '').replace(/\s+/g, ' ').trim(), available }});
  }}
  return JSON.stringify({{ clicked: false, available }});
}})()"#
    )
}

/// Fill visible Gemini Web skill editor fields (name, description, instructions).
pub fn js_fill_skill_editor(
    name: &str,
    description: Option<&str>,
    instructions: Option<&str>,
) -> String {
    let name_lit = js_str(name);
    let desc_lit = description.map(js_str).unwrap_or_else(|| "null".into());
    let instr_lit = instructions.map(js_str).unwrap_or_else(|| "null".into());
    format!(
        r#"(() => {{
  {COMMON_HELPERS}
  const OV = {{ input: [], send: [], stop: [], resp: [], mode: [], newChat: [] }};
  {ANGULAR_SET_VALUE_HELPER}
  const isInMain = el => !el.closest('nav, aside, bard-sidenav');
  const fields = Array.from(document.querySelectorAll('input[type="text"], input:not([type]), textarea, [contenteditable="true"]'))
    .filter(el => isVisible(el) && isInMain(el) && !el.disabled && !el.readOnly)
    .filter(el => {{
      const l = labelForField(el);
      return !(el.tagName === 'INPUT' && (l.includes('search') || l.includes('搜索')));
    }});
  const fieldsFound = fields.map(el => {{
    const r = el.getBoundingClientRect();
    return el.tagName.toLowerCase() + ':' + (labelForField(el).slice(0, 40) || Math.round(r.width) + 'x' + Math.round(r.height));
  }});

  let nameEl = fields.find(el => /名称|技能名|标题|skill\s*name|\bname\b|\btitle\b/.test(labelForField(el)));
  let descEl = fields.find(el => el !== nameEl && /描述|简介|说明|description|summary/.test(labelForField(el)));
  let instrEl = fields.find(el => el !== nameEl && el !== descEl && /指令|规则|内容|提示词|instruction|prompt|system|guideline|body/.test(labelForField(el)));

  // Fallback heuristics by element type and vertical size.
  if (!nameEl) nameEl = fields.find(el => el.tagName === 'INPUT');
  const multiLines = fields.filter(el => el !== nameEl && (el.tagName === 'TEXTAREA' || el.isContentEditable));
  if (!instrEl && multiLines.length > 0) {{
    const sorted = multiLines.slice().sort((a, b) => b.getBoundingClientRect().height - a.getBoundingClientRect().height);
    instrEl = sorted[0];
  }}
  if (!descEl) {{
    descEl = fields.find(el => el !== nameEl && el !== instrEl);
  }}

  const filled = [];
  if (nameEl && setAngularValue(nameEl, {name_lit})) filled.push('name');
  const descVal = {desc_lit};
  if (descVal !== null && descEl && setAngularValue(descEl, descVal)) filled.push('description');
  const instrVal = {instr_lit};
  if (instrVal !== null && instrEl && setAngularValue(instrEl, instrVal)) filled.push('instructions');

  const btns = Array.from(document.querySelectorAll('button, [role="button"]')).filter(el => isVisible(el) && isInMain(el));
  const btnLabels = btns.map(b => String(b.innerText || b.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim()).filter(Boolean).slice(0, 20);
  const saveBtn = btns.find(b => /^(?:保存|save|创建|create|完成|done|发布|publish)$/i.test(String(b.innerText || b.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim()));
  return JSON.stringify({{
    ok: filled.length > 0,
    fields_found: fieldsFound,
    filled,
    save_button_found: !!saveBtn,
    save_button_disabled: saveBtn ? (!!saveBtn.disabled || saveBtn.getAttribute('aria-disabled') === 'true') : false,
    available_buttons: btnLabels,
    url: String(location.href || '')
  }});
}})()"#
    )
}

/// Click the primary Save / Create button in the Gemini Web skill editor.
pub fn js_click_skill_save() -> String {
    format!(
        r#"(() => {{
  {COMMON_HELPERS}
  const OV = {{ input: [], send: [], stop: [], resp: [], mode: [], newChat: [] }};
  {ANGULAR_SET_VALUE_HELPER}
  const isInMain = el => !el.closest('nav, aside, bard-sidenav');
  const btns = Array.from(document.querySelectorAll('button, [role="button"]')).filter(el => isVisible(el) && isInMain(el));
  const available = btns.map(b => String(b.innerText || b.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim()).filter(Boolean).slice(0, 20);
  const hit = btns.find(b => {{
    const t = String(b.innerText || b.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim();
    if (/取消|cancel|使用 gemini/i.test(t)) return false;
    return /^(?:保存|save|创建|create|发布|publish|完成|done)$/i.test(t);
  }});
  if (hit && !hit.disabled && hit.getAttribute('aria-disabled') !== 'true') {{
    clickMouse(hit);
    return JSON.stringify({{ clicked: true, label: String(hit.innerText || '').trim(), available_buttons: available }});
  }}
  return JSON.stringify({{ clicked: false, disabled: hit ? true : false, available_buttons: available }});
}})()"#
    )
}

/// Upload a local SKILL.md / zip file into the skill upload dialog's `<input type="file">`.
pub fn js_upload_skill_file(filename: &str, mime_type: &str, base64_data: &str) -> String {
    let name_lit = js_str(filename);
    let mime_lit = js_str(mime_type);
    let b64_lit = js_str(base64_data);
    format!(
        r#"(() => {{
  const inputs = Array.from(document.querySelectorAll('input[type="file"]'))
    .filter(n => !n.closest('nav, aside, bard-sidenav'));
  const chosen = inputs[0];
  if (!chosen) return JSON.stringify({{ ok: false, error: 'no file input found on skill upload page' }});
  const binStr = atob({b64_lit});
  const bytes = new Uint8Array(binStr.length);
  for (let i = 0; i < binStr.length; i++) bytes[i] = binStr.charCodeAt(i);
  const file = new File([bytes], {name_lit}, {{ type: {mime_lit}, lastModified: Date.now() }});
  const dt = new DataTransfer();
  dt.items.add(file);
  chosen.files = dt.files;
  chosen.dispatchEvent(new Event('input', {{ bubbles: true }}));
  chosen.dispatchEvent(new Event('change', {{ bubbles: true }}));
  return JSON.stringify({{ ok: true, filename: {name_lit} }});
}})()"#
    )
}

/// Open the `...` more-options menu on a skill card matching `name`.
pub fn js_delete_skill_open_menu(name: &str) -> String {
    let target_lit = js_str(name);
    format!(
        r#"(() => {{
  {COMMON_HELPERS}
  const OV = {{ input: [], send: [], stop: [], resp: [], mode: [], newChat: [] }};
  {ANGULAR_SET_VALUE_HELPER}
  const target = String({target_lit} || '').trim().toLowerCase();
  const isInMain = el => !el.closest('nav, aside, bard-sidenav');
  // Live Gemini Web DOM: button labeled `"Name, Description"` with sibling `more_horiz` / `more_vert` button.
  const mainBtns = Array.from(document.querySelectorAll('button, [role="button"]'))
    .filter(el => isVisible(el) && isInMain(el));
  for (const b of mainBtns) {{
    const raw = String(b.innerText || b.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim();
    const lower = raw.toLowerCase();
    const commaIdx = raw.indexOf(', ');
    const namePart = commaIdx > 0 ? raw.slice(0, commaIdx).trim().toLowerCase() : lower;
    if (namePart === target) {{
      const row = b.parentElement || b;
      const moreBtn = Array.from(row.querySelectorAll('button')).find(x => {{
        if (x === b) return false;
        const t = String(x.innerText || x.getAttribute('aria-label') || '').trim().toLowerCase();
        return t === 'more_horiz' || t === 'more_vert' || t.includes('更多') || t.includes('more') || t.includes('option');
      }});
      if (moreBtn) {{
        clickMouse(moreBtn);
        return JSON.stringify({{ ok: true }});
      }}
    }}
  }}
  const cards = Array.from(document.querySelectorAll('[class*="skill" i], [data-test-id*="skill" i], mat-card, li, div'))
    .filter(el => isVisible(el) && isInMain(el) && el.children.length <= 6 && (el.innerText || '').length <= 1500);
  const card = cards.find(el => {{
    const firstLine = String(el.innerText || '').split('\n')[0].trim().toLowerCase();
    const btn = el.querySelector('button[aria-label*="更多"], button[aria-label*="more" i], button');
    return !!btn && firstLine === target;
  }});
  if (!card) return JSON.stringify({{ ok: false, error: 'skill card not found: ' + target }});
  const moreBtn = card.querySelector('button[aria-label*="更多"], button[aria-label*="more" i], button[aria-label*="选项"], button[aria-label*="option" i]')
    || Array.from(card.querySelectorAll('button')).pop();
  if (!moreBtn) return JSON.stringify({{ ok: false, error: 'more-options button not found on skill card' }});
  clickMouse(moreBtn);
  return JSON.stringify({{ ok: true }});
}})()"#
    )
}

/// Click `删除`/`Delete` in an open menu or confirmation dialog.
pub fn js_delete_skill_confirm() -> String {
    format!(
        r#"(() => {{
  {COMMON_HELPERS}
  const OV = {{ input: [], send: [], stop: [], resp: [], mode: [], newChat: [] }};
  {ANGULAR_SET_VALUE_HELPER}
  const items = Array.from(document.querySelectorAll('.cdk-overlay-pane [role="menuitem"], .cdk-overlay-pane button, .mat-mdc-menu-panel button, mat-dialog-container button, [role="dialog"] button'))
    .filter(isVisible);
  const hit = items.find(el => {{
    const t = String(el.innerText || el.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim().toLowerCase();
    return t === '删除' || t === 'delete' || t === 'remove' || t === '移除' || t === '确认删除' || t.includes('delete');
  }});
  if (hit) {{
    clickMouse(hit);
    return JSON.stringify({{ clicked: true, label: String(hit.innerText || '').trim() }});
  }}
  return JSON.stringify({{ clicked: false, available: items.map(e => String(e.innerText || '').trim()).filter(Boolean) }});
}})()"#
    )
}

/// Click the `关联应用` / `Connected apps` tab on Gemini Web Customize pages.
pub fn js_click_connected_apps_tab() -> String {
    format!(
        r#"(() => {{
  {COMMON_HELPERS}
  const OV = {{ input: [], send: [], stop: [], resp: [], mode: [], newChat: [] }};
  {ANGULAR_SET_VALUE_HELPER}
  const tabs = Array.from(document.querySelectorAll('a, button, [role="tab"]'))
    .filter(el => isVisible(el) && !el.closest('nav, aside, bard-sidenav'));
  const hit = tabs.find(el => {{
    const t = String(el.innerText || el.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim().toLowerCase();
    return t === '关联应用' || t === '已关联的应用' || t === 'connected apps' || t === 'apps' || t.includes('connected app');
  }});
  if (hit) {{
    clickMouse(hit);
    return JSON.stringify({{ clicked: true, label: String(hit.innerText || '').trim(), href: hit.getAttribute('href') || '' }});
  }}
  return JSON.stringify({{ clicked: false, url: String(location.href || '') }});
}})()"#
    )
}

/// Scrape connected apps and custom MCP servers on Gemini Web Customize -> Connected Apps.
pub fn js_list_web_mcps() -> String {
    format!(
        r#"(() => {{
  {COMMON_HELPERS}
  const OV = {{ input: [], send: [], stop: [], resp: [], mode: [], newChat: [] }};
  {ANGULAR_SET_VALUE_HELPER}
  const w = isCustomizeWall();
  if (w.loginWall || w.challengeWall) {{
    return JSON.stringify({{
      ok: false, login_wall: w.loginWall, challenge_wall: w.challengeWall,
      url: w.url, apps: [], custom_add_available: false, diagnostic_note: w.loginWall ? 'login required' : 'challenge required'
    }});
  }}
  const isInMain = el => !el.closest('nav, aside, bard-sidenav, .cdk-overlay-pane');
  const stripIcons = s => String(s || '')
    .replace(/^(?:add_2|add|edit|spark|auto_awesome|extension)\s+/i, '')
    .replace(/\s*(?:more_horiz|more_vert|add_2|add|arrow_drop_down|chevron_right)\s*$/i, '')
    .replace(/\s+/g, ' ')
    .trim();
  const btns = Array.from(document.querySelectorAll('button, a, [role="button"]')).filter(el => isVisible(el) && isInMain(el));
  const addCustomBtn = btns.find(b => {{
    const t = stripIcons(b.innerText || b.getAttribute('aria-label') || '').toLowerCase();
    return t === '自定义' || t === '+ 自定义' || t === 'custom'
      || t.includes('自定义应用') || t.includes('custom app') || t.includes('add custom')
      || t.includes('添加 mcp') || t.includes('add mcp') || (t.includes('自定义') && t.includes('mcp'));
  }});
  const btnLabels = btns.map(b => String(b.innerText || b.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim()).filter(Boolean).slice(0, 24);
  const apps = [];
  const seen = new Set();
  const skipSet = new Set(['发现', '关联应用', 'skill', 'skills', '自定义', 'custom', '完成', 'done', 'more_horiz', 'more_vert']);

  // Live Gemini Web /customize/connectors pattern: button `"Name, Description"` with sibling `more_horiz` button.
  for (const b of btns) {{
    const raw = String(b.innerText || b.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim();
    const clean = stripIcons(raw);
    if (!clean || clean.length < 2 || skipSet.has(clean.toLowerCase())) continue;
    const next = b.nextElementSibling;
    const nextTxt = next ? String(next.innerText || '').trim().toLowerCase() : '';
    const hasSiblingMenu = next && (nextTxt === 'more_horiz' || nextTxt === 'more_vert');
    const commaIdx = clean.indexOf(', ');
    if (hasSiblingMenu || (commaIdx > 1 && commaIdx < 60 && clean.length > 16)) {{
      const name = commaIdx > 0 ? clean.slice(0, commaIdx).trim() : clean.slice(0, 60).trim();
      const desc = commaIdx > 0 ? clean.slice(commaIdx + 2).trim() : '';
      const nl = name.toLowerCase();
      if (!name || seen.has(nl) || skipSet.has(nl)) continue;
      seen.add(nl);
      const row = b.parentElement || b;
      const rowText = String(row.innerText || raw);
      const toggle = row.querySelector('input[type="checkbox"], [role="switch"], mat-slide-toggle');
      const connected = toggle
        ? (toggle.checked === true || toggle.getAttribute('aria-checked') === 'true' || String(toggle.className || '').includes('checked'))
        : !/未关联|not connected|disconnected/i.test(rowText);
      const urlMatch = rowText.match(/https:\/\/[^\s]+/);
      const isCustom = /自定义|custom|mcp/i.test(rowText) || !!urlMatch;
      apps.push({{
        name,
        description: desc.slice(0, 240),
        connected,
        is_custom: isCustom,
        server_url: urlMatch ? urlMatch[0] : null,
        section: isCustom ? 'custom' : 'connected_apps'
      }});
    }}
  }}

  // Secondary card/switch fallback.
  if (apps.length === 0) {{
    const cards = Array.from(document.querySelectorAll('mat-card, [class*="extension" i], [class*="app-card" i], [data-test-id*="extension" i], [data-test-id*="app" i], li'))
      .filter(el => isVisible(el) && isInMain(el) && el.children.length <= 10);
    for (const el of cards) {{
      const raw = String(el.innerText || '').trim();
      const lines = raw.split('\n').map(s => s.trim()).filter(Boolean);
      if (lines.length === 0 || lines.length > 8 || raw.length > 360) continue;
      const toggle = el.querySelector('input[type="checkbox"], [role="switch"], mat-slide-toggle');
      if (!toggle && !raw.toLowerCase().includes('mcp') && !String(el.className || '').toLowerCase().includes('extension')) continue;
      const name = stripIcons(lines[0]).slice(0, 80);
      const nl = name.toLowerCase();
      if (!name || seen.has(nl) || skipSet.has(nl)) continue;
      seen.add(nl);
      const desc = lines.slice(1).join(' ').slice(0, 240);
      const connected = toggle
        ? (toggle.checked === true || toggle.getAttribute('aria-checked') === 'true' || String(toggle.className || '').includes('checked'))
        : /已关联|connected/i.test(raw);
      const urlMatch = raw.match(/https:\/\/[^\s]+/);
      const isCustom = /自定义|custom|mcp/i.test(raw) || !!urlMatch;
      apps.push({{
        name,
        description: desc,
        connected,
        is_custom: isCustom,
        server_url: urlMatch ? urlMatch[0] : null,
        section: isCustom ? 'custom' : 'connected_apps'
      }});
    }}
  }}
  return JSON.stringify({{
    ok: true,
    login_wall: false,
    challenge_wall: false,
    url: w.url,
    apps,
    custom_add_available: !!addCustomBtn,
    custom_add_label: addCustomBtn ? String(addCustomBtn.innerText || addCustomBtn.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim() : null,
    available_buttons: btnLabels,
    diagnostic_note: addCustomBtn
      ? ('Found ' + apps.length + ' app(s); custom MCP add button available')
      : ('Found ' + apps.length + ' app(s); custom MCP button not detected (may require personal account / US region / English UI or different tab)')
  }});
}})()"#
    )
}

/// Click the `Add a custom app` / `添加自定义应用` button on Gemini Web Connected Apps.
pub fn js_open_add_web_mcp_dialog() -> String {
    format!(
        r#"(() => {{
  {COMMON_HELPERS}
  const OV = {{ input: [], send: [], stop: [], resp: [], mode: [], newChat: [] }};
  {ANGULAR_SET_VALUE_HELPER}
  const btns = Array.from(document.querySelectorAll('button, a, [role="button"]'))
    .filter(el => isVisible(el) && !el.closest('nav, aside, bard-sidenav'));
  const hit = btns.find(b => {{
    const t = String(b.innerText || b.getAttribute('aria-label') || '')
      .replace(/^(?:add_2|add)\s+/i, '')
      .replace(/\s+/g, ' ')
      .trim()
      .toLowerCase();
    return t === '自定义' || t === '+ 自定义' || t === 'custom'
      || t.includes('添加自定义应用') || t.includes('add a custom app') || t.includes('add custom app')
      || t.includes('添加 mcp') || t.includes('add mcp') || t.includes('custom app');
  }});
  if (hit) {{
    clickMouse(hit);
    return JSON.stringify({{ clicked: true, label: String(hit.innerText || '').trim() }});
  }}
  return JSON.stringify({{
    clicked: false,
    available_buttons: btns.map(b => String(b.innerText || b.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim()).filter(Boolean).slice(0, 20)
  }});
}})()"#
    )
}

/// Step 1 (optional): expand the "Advanced / 高级" section of the custom MCP dialog so Angular
/// mounts secret/OAuth input controls before credential delivery.
pub fn js_expand_web_mcp_advanced() -> String {
    format!(
        r#"(() => {{
  const OV = {{ input: [], send: [], stop: [], resp: [], mode: [], newChat: [] }};
  {COMMON_HELPERS}
  {ANGULAR_SET_VALUE_HELPER}
  const scope = document.querySelector('[role="dialog"], mat-dialog-container, .cdk-overlay-pane') || document;
  const toggles = Array.from(scope.querySelectorAll('button, [role="button"], mat-expansion-panel-header, summary'))
    .filter(isNotHidden);
  const adv = toggles.find(el => /高级|advanced|show more|展开/i.test(String(el.innerText || el.getAttribute('aria-label') || '')));
  if (adv) {{
    clickMouse(adv);
    return JSON.stringify({{ expanded: true }});
  }}
  return JSON.stringify({{ expanded: false }});
}})()"#
    )
}

/// Step 2 (when credentials are supplied): install a one-shot WebView2 `chrome.webview` message
/// receiver authenticated by `nonce` so `client_id` / `client_secret` / `bearer_token` are delivered
/// via `PostWebMessageAsJson` rather than embedded as plaintext literals in `ExecuteScript` source.
pub fn js_install_web_mcp_secret_receiver(nonce: &str) -> String {
    let nonce_lit = js_str(nonce);
    format!(
        r#"(() => {{
  const OV = {{ input: [], send: [], stop: [], resp: [], mode: [], newChat: [] }};
  {COMMON_HELPERS}
  {ANGULAR_SET_VALUE_HELPER}
  const nonce = {nonce_lit};
  window.__gwmMcpSecretMatched = window.__gwmMcpSecretMatched || {{}};
  window.__gwmMcpSecretMatched[nonce] = [];
  if (!window.chrome || !window.chrome.webview || !window.chrome.webview.addEventListener) {{
    return JSON.stringify({{ ok: false, error: 'chrome.webview messaging bridge unavailable' }});
  }}
  const onMsg = (ev) => {{
    const msg = ev && ev.data;
    if (!msg || msg.__gwm_mcp_secret_nonce !== nonce) return;
    window.chrome.webview.removeEventListener('message', onMsg);
    const scope = document.querySelector('[role="dialog"], mat-dialog-container, .cdk-overlay-pane') || document;
    const inputs = Array.from(scope.querySelectorAll('input[type="url"], input[type="text"], input[type="password"], input:not([type]), textarea'))
      .filter(el => isNotHidden(el) && !el.disabled && !el.readOnly && !el.closest('nav, aside, bard-sidenav'));
    const cidEl = inputs.find(el => /client[_\s-]*id|客户端\s*id/.test(labelForField(el)));
    const csecEl = inputs.find(el => el.type === 'password' || /client[_\s-]*secret|客户端密钥|secret/.test(labelForField(el)));
    const tokEl = inputs.find(el => el !== csecEl && /token|bearer|令牌|api[_\s-]*key/.test(labelForField(el)));
    const matched = [];
    if (typeof msg.client_id === 'string' && cidEl && setAngularValue(cidEl, msg.client_id)) matched.push('client_id');
    if (typeof msg.client_secret === 'string' && csecEl && setAngularValue(csecEl, msg.client_secret)) matched.push('client_secret');
    if (typeof msg.bearer_token === 'string' && tokEl && setAngularValue(tokEl, msg.bearer_token)) matched.push('bearer_token');
    window.__gwmMcpSecretMatched[nonce] = matched;
  }};
  window.chrome.webview.addEventListener('message', onMsg);
  return JSON.stringify({{ ok: true }});
}})()"#
    )
}

/// Fill the non-secret fields of the custom MCP server dialog/form and submit.
/// Secret values are NEVER interpolated into this eval script (they arrive via `PostWebMessageAsJson`).
pub fn js_fill_add_web_mcp_form(
    server_url: &str,
    name: Option<&str>,
    description: Option<&str>,
    secret_nonce: Option<&str>,
) -> String {
    let url_lit = js_str(server_url);
    let name_lit = name.map(js_str).unwrap_or_else(|| "null".into());
    let desc_lit = description.map(js_str).unwrap_or_else(|| "null".into());
    let nonce_lit = secret_nonce.map(js_str).unwrap_or_else(|| "null".into());
    format!(
        r#"(() => {{
  const OV = {{ input: [], send: [], stop: [], resp: [], mode: [], newChat: [] }};
  {COMMON_HELPERS}
  {ANGULAR_SET_VALUE_HELPER}
  const scope = document.querySelector('[role="dialog"], mat-dialog-container, .cdk-overlay-pane') || document;
  const allInputs = Array.from(scope.querySelectorAll('input[type="url"], input[type="text"], input[type="password"], input:not([type]), textarea'))
    .filter(el => !el.disabled && !el.readOnly && !el.closest('nav, aside, bard-sidenav'));
  const visInputs = allInputs.filter(isVisible);
  const inputs = visInputs.length > 0 ? visInputs : allInputs.filter(isNotHidden);

  const urlEl = inputs.find(el => el.type === 'url' || /mcp|url|网址|服务器|server|endpoint/.test(labelForField(el)))
    || inputs.find(el => el.tagName === 'INPUT' && el.type !== 'password');
  const nameEl = inputs.find(el => el !== urlEl && /名称|\bname\b|标题|\btitle\b/.test(labelForField(el)));
  const descEl = inputs.find(el => el !== urlEl && el !== nameEl && /描述|简介|description/.test(labelForField(el)));

  const matched = [];
  if (urlEl && setAngularValue(urlEl, {url_lit})) matched.push('server_url');
  const nv = {name_lit};
  if (nv !== null && nameEl && setAngularValue(nameEl, nv)) matched.push('name');
  const dv = {desc_lit};
  if (dv !== null && descEl && setAngularValue(descEl, dv)) matched.push('description');

  const nonce = {nonce_lit};
  if (nonce !== null && window.__gwmMcpSecretMatched && Array.isArray(window.__gwmMcpSecretMatched[nonce])) {{
    for (const f of window.__gwmMcpSecretMatched[nonce]) {{
      if (!matched.includes(f)) matched.push(f);
    }}
    delete window.__gwmMcpSecretMatched[nonce];
  }}

  const allBtns = Array.from(scope.querySelectorAll('button, [role="button"]'));
  const visBtns = allBtns.filter(isVisible);
  const btns = visBtns.length > 0 ? visBtns : allBtns.filter(isNotHidden);
  const avail = btns.map(b => String(b.innerText || b.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim()).filter(Boolean).slice(0, 20);
  const submit = btns.find(b => {{
    const t = String(b.innerText || b.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim();
    if (/取消|cancel|关闭|close|高级|advanced/i.test(t)) return false;
    return /^(?:下一步|next|连接|connect|添加|add|保存|save|确定|confirm)$/i.test(t);
  }});
  let submitClicked = false;
  if (matched.includes('server_url') && submit && !submit.disabled && submit.getAttribute('aria-disabled') !== 'true') {{
    clickMouse(submit);
    submitClicked = true;
  }}
  return JSON.stringify({{
    ok: matched.includes('server_url'),
    applied: submitClicked,
    matched_fields: matched,
    submit_clicked: submitClicked,
    available_buttons: avail,
    url: String(location.href || ''),
    diagnostic_note: matched.includes('server_url')
      ? (submitClicked ? 'Filled custom MCP form and submitted' : 'Filled custom MCP form; submit button disabled or awaiting manual step')
      : 'Custom MCP URL input field not found'
  }});
}})()"#
    )
}

/// Remove or disconnect a custom MCP app card matching `name`.
pub fn js_remove_web_mcp(name: &str) -> String {
    let target_lit = js_str(name);
    format!(
        r#"(() => {{
  {COMMON_HELPERS}
  const OV = {{ input: [], send: [], stop: [], resp: [], mode: [], newChat: [] }};
  {ANGULAR_SET_VALUE_HELPER}
  const target = String({target_lit} || '').trim().toLowerCase();
  const cards = Array.from(document.querySelectorAll('mat-card, [class*="extension" i], [class*="app-card" i], li, div'))
    .filter(el => isVisible(el) && !el.closest('nav, aside, bard-sidenav') && el.children.length <= 10 && (el.innerText || '').length <= 360);
  const card = cards.find(el => String(el.innerText || '').split('\n')[0].trim().toLowerCase() === target);
  if (!card) return JSON.stringify({{ ok: false, error: 'MCP app card not found: ' + target }});
  const btn = card.querySelector('button[aria-label*="移除"], button[aria-label*="删除"], button[aria-label*="remove" i], button[aria-label*="delete" i], button[aria-label*="更多"], button[aria-label*="more" i]')
    || Array.from(card.querySelectorAll('button')).pop();
  if (!btn) return JSON.stringify({{ ok: false, error: 'action button not found on MCP card' }});
  clickMouse(btn);
  return JSON.stringify({{ ok: true }});
}})()"#
    )
}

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
function firstMatch(selectors) {
  for (const sel of selectors) {
    try {
      const nodes = document.querySelectorAll(sel);
      for (const n of nodes) {
        if (isVisible(n)) return { el: n, selector: sel };
      }
    } catch (_) {}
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
  return firstMatch(sels);
}
function readComposerText(el) {
  if (!el) return '';
  return (el.tagName === 'TEXTAREA' || el.tagName === 'INPUT') ? (el.value || '') : (el.innerText || el.textContent || '');
}
function findSendBtn() {
  const sels = [
    ...OV.send,
    'button.send-button',
    'button[aria-label*="Send" i]',
    'button[aria-label*="发送"]',
    'button[aria-label*="Submit" i]',
    'button[aria-label*="提交"]',
    'button[data-test-id*="send" i]'
  ];
  function isNonSendAction(el) {
    if (!el || el.closest('model-response, user-query, nav, aside, bard-sidenav, a[href*="/app/"], [data-test-id*="conversation"]')) return true;
    const lbl = ((el.getAttribute('aria-label') || '') + ' ' + (el.innerText || '')).trim().toLowerCase();
    return lbl.includes('feedback') || lbl.includes('反馈')
      || lbl.includes('send to ') || lbl.includes('发送到') || lbl.includes('发送至');
  }
  for (const sel of sels) {
    try {
      const nodes = document.querySelectorAll(sel);
      for (const n of nodes) {
        if (isVisible(n) && !isNonSendAction(n)) return { el: n, selector: sel };
      }
    } catch (_) {}
  }
  const btns = document.querySelectorAll('button');
  for (const b of btns) {
    if (!isVisible(b) || isNonSendAction(b)) continue;
    const label = ((b.getAttribute('aria-label') || '') + ' ' + (b.innerText || '')).toLowerCase();
    if (label.includes('send') || label.includes('发送')) return { el: b, selector: 'text-fallback:send' };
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
    'button[aria-label*="Stop" i]',
    'button[aria-label*="停止"]',
    'button[aria-label*="Cancel" i]'
  ];
  return firstMatch(sels);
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
      for (const n of document.querySelectorAll(sel)) {
        if (isVisible(n) && !isUploadBtn(n)) return { el: n, selector: sel };
      }
    } catch (_) {}
  }
  const fallback = ['button[aria-label*="Tools" i]', 'button[aria-label*="工具"]'];
  for (const sel of fallback) {
    try {
      for (const n of document.querySelectorAll(sel)) {
        if (isVisible(n) && !isUploadBtn(n)) return { el: n, selector: sel };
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
    '.model-response-text'
  ];
  for (const sel of sels) {
    try {
      const all = Array.from(document.querySelectorAll(sel));
      const vis = all.filter(isVisible);
      if (vis.length > 0) return { nodes: vis, selector: sel };
      // Background/hidden WebView2 tabs may pause opacity/layout transitions while DOM text is populated.
      const nonEmpty = all.filter(n => isNotHidden(n) && ((n.innerText || n.textContent || '').trim().length > 0));
      if (nonEmpty.length > 0) return { nodes: nonEmpty, selector: sel + ':hidden-tab' };
    } catch (_) {}
  }
  return { nodes: [], selector: null };
}
function extractRemoteId(url) {
  const m = String(url || '').match(/\/(?:app|agent|tasks?)\/([a-zA-Z0-9_-]{6,})(?:[/?#]|$)/);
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
  const labels = {candidates};
  function isVisible(el) {{
    if (!el) return false;
    const r = el.getBoundingClientRect();
    return r.width > 4 && r.height > 4 && getComputedStyle(el).visibility !== 'hidden' && getComputedStyle(el).display !== 'none';
  }}
  const items = document.querySelectorAll('[role="menuitem"], [role="option"], [role="radio"], mat-option, [role="listbox"] button, .cdk-overlay-pane button');
  for (const label of labels) {{
    const l = String(label).toLowerCase();
    for (const el of items) {{
      if (!isVisible(el)) continue;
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
/// displays the requested model label; otherwise click it to open the dropdown menu.
pub fn js_open_model_picker(overrides: &SelectorOverrides, model_raw: &str) -> String {
    let ov = selector_arrays_js(overrides);
    let candidates = json!(crate::models::model_candidate_labels(model_raw));
    format!(
        r#"(() => {{
  {ov}
  {COMMON_HELPERS}
  const labels = {candidates};
  if (labels.length === 0) {{
    return JSON.stringify({{ applied: true, note: 'default/auto model active' }});
  }}
  const btn = findModeBtn();
  if (!btn) {{
    return JSON.stringify({{ applied: false, note: 'model picker button not found on page; kept current model' }});
  }}
  const curText = String(btn.el.innerText || btn.el.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim();
  const curLower = curText.toLowerCase();
  for (const label of labels) {{
    const l = String(label).toLowerCase();
    if (curLower === l || curLower.includes(l)) {{
      return JSON.stringify({{ applied: true, note: 'already on model: ' + curText }});
    }}
  }}
  btn.el.click();
  return JSON.stringify({{ applied: false, menu_opened: true, note: 'opened model picker from: ' + curText }});
}})()"#
    )
}

/// Step 2 of Gemini Web model selection: pick the matching option inside the opened menu,
/// honestly reporting available options if none matches.
pub fn js_pick_model_option(model_raw: &str) -> String {
    let candidates = json!(crate::models::model_candidate_labels(model_raw));
    format!(
        r#"(() => {{
  const labels = {candidates};
  function isVisible(el) {{
    if (!el) return false;
    const r = el.getBoundingClientRect();
    return r.width > 4 && r.height > 4 && getComputedStyle(el).visibility !== 'hidden' && getComputedStyle(el).display !== 'none';
  }}
  const items = Array.from(document.querySelectorAll('[role="menuitemradio"], [role="menuitem"], [role="option"], [role="radio"], mat-option, [role="listbox"] button, .cdk-overlay-pane button, .cdk-overlay-pane [tabindex="0"]'))
    .filter(isVisible);
  const seen = [];
  for (const el of items) {{
    const txt = String(el.innerText || el.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim();
    if (txt && txt.length <= 64 && !seen.includes(txt)) seen.push(txt);
  }}
  // Pass 1: exact or word-level match
  for (const label of labels) {{
    const l = String(label).toLowerCase();
    for (const el of items) {{
      const txt = String(el.innerText || el.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim();
      const tl = txt.toLowerCase();
      if (tl === l || tl.startsWith(l + ' ') || tl.endsWith(' ' + l)) {{
        el.click();
        return JSON.stringify({{ applied: true, note: 'selected model: ' + txt }});
      }}
    }}
  }}
  // Pass 2: contained substring match
  for (const label of labels) {{
    const l = String(label).toLowerCase();
    for (const el of items) {{
      const txt = String(el.innerText || el.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim();
      if (txt.length <= 80 && txt.toLowerCase().includes(l)) {{
        el.click();
        return JSON.stringify({{ applied: true, note: 'selected model: ' + txt }});
      }}
    }}
  }}
  document.dispatchEvent(new KeyboardEvent('keydown', {{ key: 'Escape', code: 'Escape', bubbles: true }}));
  return JSON.stringify({{ applied: false, note: 'model option not found; available=[' + seen.slice(0, 12).join(', ') + ']' }});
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
    if (after.length > before.length || after.includes(txt)) handled = true;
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

/// Click Send button (with safe Enter key fallback only if button absent/disabled).
pub fn js_submit(overrides: &SelectorOverrides) -> String {
    let ov = selector_arrays_js(overrides);
    format!(
        r#"(() => {{
  {ov}
  {COMMON_HELPERS}
  const btn = findSendBtn();
  if (btn && !btn.el.disabled && btn.el.getAttribute('aria-disabled') !== 'true') {{
    const r = btn.el.getBoundingClientRect();
    const cx = r.left + r.width / 2;
    const cy = r.top + r.height / 2;
    btn.el.dispatchEvent(new PointerEvent('pointerover', {{ bubbles: true, clientX: cx, clientY: cy }}));
    btn.el.dispatchEvent(new MouseEvent('mouseover', {{ bubbles: true, clientX: cx, clientY: cy }}));
    btn.el.click();
    return JSON.stringify({{ ok: true, method: 'click:' + btn.selector }});
  }}
  const inp = findInput();
  if (inp) {{
    inp.el.focus();
    inp.el.dispatchEvent(new KeyboardEvent('keydown', {{ key: 'Enter', code: 'Enter', bubbles: true, cancelable: true }}));
    inp.el.dispatchEvent(new KeyboardEvent('keyup', {{ key: 'Enter', code: 'Enter', bubbles: true }}));
    return JSON.stringify({{ ok: true, method: 'enter_fallback' }});
  }}
  return JSON.stringify({{ ok: false, error: 'neither send button nor input found' }});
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
  const text = lastNode
    ? (hasCodeBlock
        ? serializeVisible(lastNode).replace(/\n{{3,}}/g, '\n\n').trim()
        : ((lastNode.innerText || '').trim() || (lastNode.textContent || '').trim()))
    : '';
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
    generating: !!stop,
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
pub fn js_count_attachments(overrides: &SelectorOverrides) -> String {
    let ov = selector_arrays_js(overrides);
    format!(
        r#"(() => {{
  {ov}
  {COMMON_HELPERS}
  const sels = [
    'uploader-file-preview',
    'uploader-file-preview-container',
    'file-preview',
    'image-preview',
    '.file-preview',
    '.attachment-preview',
    '[data-test-id*="file-preview" i]',
    '[data-test-id*="image-preview" i]',
    '[data-test-id*="attachment-chip" i]',
    'input-area-v2 img[src^="blob:"]',
    'input-area-v2 img[src^="data:image/"]',
    'button[aria-label*="Remove file" i]',
    'button[aria-label*="Remove image" i]',
    'button[aria-label*="Remove attachment" i]',
    'button[aria-label*="移除"]',
    'button[aria-label*="删除附件"]',
    'button[aria-label*="删除文件"]',
    'button[aria-label*="删除图片"]'
  ];
  const seen = new Set();
  for (const sel of sels) {{
    try {{
      for (const el of document.querySelectorAll(sel)) {{
        if (el.closest('model-response, user-query, nav, aside, bard-sidenav')) continue;
        if (isNotHidden(el)) seen.add(el);
      }}
    }} catch (_) {{}}
  }}
  const busy = Array.from(document.querySelectorAll('input-area-v2 [role="progressbar"], input-area-v2 mat-progress-bar, input-area-v2 mat-spinner, uploader-file-preview [role="progressbar"]'))
    .some(el => isNotHidden(el));
  const send = findSendBtn();
  const sendReady = !!(send && !send.el.disabled && send.el.getAttribute('aria-disabled') !== 'true');
  return JSON.stringify({{ count: seen.size, busy, send_ready: sendReady }});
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
    const target = el.closest('input-area-v2, rich-textarea, form') || el.parentElement || el;
    target.dispatchEvent(new DragEvent('dragenter', {{ dataTransfer: dt, bubbles: true, cancelable: true }}));
    target.dispatchEvent(new DragEvent('dragover', {{ dataTransfer: dt, bubbles: true, cancelable: true }}));
    target.dispatchEvent(new DragEvent('drop', {{ dataTransfer: dt, bubbles: true, cancelable: true }}));
    return JSON.stringify({{ ok: true, method: 'drop_event' }});
  }}
  if (tier === 'file_input') {{
    const inputs = Array.from(document.querySelectorAll('input[type="file"]'))
      .filter(n => !n.closest('model-response, user-query, nav, aside, bard-sidenav'));
    const isImg = mimeType.startsWith('image/');
    const chosen = inputs.find(n => {{
      const acc = String(n.getAttribute('accept') || '').toLowerCase();
      if (!acc) return true;
      return isImg ? acc.includes('image') || acc.includes('*/*') : !acc.startsWith('image/') || acc.includes('*/*');
    }}) || inputs[0];
    if (!chosen) return JSON.stringify({{ ok: false, error: 'no file input element available' }});
    chosen.files = dt.files;
    chosen.dispatchEvent(new Event('input', {{ bubbles: true }}));
    chosen.dispatchEvent(new Event('change', {{ bubbles: true }}));
    return JSON.stringify({{ ok: true, method: 'file_input' }});
  }}
  return JSON.stringify({{ ok: false, error: 'unknown attach tier: ' + tier }});
}})()"#
    )
}

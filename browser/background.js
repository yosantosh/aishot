// Relays page context from content scripts to the AIShot native host, and keeps AIShot's list
// of open tabs current. Works in Chrome, Edge, Brave, Chromium (service worker) and Firefox
// (background script).
const api = globalThis.browser ?? globalThis.chrome;
const HOST = 'io.github.aishot.webcontext';
let port = null;

function getPort() {
  if (port) return port;
  try {
    port = api.runtime.connectNative(HOST);
    port.onDisconnect.addListener(() => {
      void api.runtime.lastError;
      port = null;
    });
  } catch (_e) {
    port = null;
  }
  return port;
}

function post(msg) {
  const p = getPort();
  if (!p) return;
  try {
    p.postMessage(msg);
  } catch (_e) {
    port = null;
  }
}

// Field caps, matching the desktop app's limits.
const LIMITS = {
  selected: 8000, context: 24000, heading: 200, title: 300, url: 500, description: 400,
  headings: 6000, lang: 20, subject: 300, from: 200, date: 80, body: 6000, msgs: 12, tabs: 60,
};

// Cut to `n` UTF-16 units without splitting a surrogate pair (a lone half is invalid JSON
// for the host).
function cap(v, n) {
  if (typeof v !== 'string') return '';
  let end = Math.min(v.length, n);
  // Content scripts cut with slice too: drop a dangling high surrogate either way.
  const c = v.charCodeAt(end - 1);
  if (end > 0 && c >= 0xd800 && c <= 0xdbff) end -= 1;
  return end === v.length ? v : v.slice(0, end);
}

function isMailUrl(u) {
  try {
    const x = new URL(u);
    return x.protocol === 'https:' && MAIL_HOSTS.test(x.hostname) &&
      (x.hostname !== 'www.icloud.com' || x.pathname.startsWith('/mail'));
  } catch (_e) {
    return false;
  }
}

const MAIL_HOSTS = /^(mail\.google\.com|outlook\.(live|office|office365)\.com|outlook\.cloud\.microsoft|mail\.yahoo\.com|mail\.proton\.me|mail\.zoho\.(com|in|eu)|www\.icloud\.com|(app\.)?fastmail\.com)$/;

// Origin + path only: query strings and fragments often carry tokens or personal ids.
function cleanUrl(u) {
  try {
    const x = new URL(u);
    if (x.protocol !== 'http:' && x.protocol !== 'https:' && x.protocol !== 'file:') return '';
    return cap(x.origin === 'null' ? x.protocol + '//' + x.pathname : x.origin + x.pathname, LIMITS.url);
  } catch (_e) {
    return '';
  }
}

api.runtime.onMessage.addListener((msg, sender) => {
  // Only our own content script, in a normal (non-incognito) tab, may send page context.
  if (sender.id !== api.runtime.id || !sender.tab || sender.tab.incognito) return;
  if (!msg || typeof msg.type !== 'string') return;
  // Mail threads only from webmail pages (a second check after the content script's).
  if (msg.type === 'aishot-mail' && !isMailUrl(sender.url || sender.tab.url || '')) return;
  const base = {
    title: cap(msg.title, LIMITS.title),
    tab_title: cap(sender.tab.title || msg.title, LIMITS.title),
    url: cap(msg.url, LIMITS.url),
    tab_id: sender.tab.id ?? -1,
    window_id: sender.tab.windowId ?? -1,
  };
  if (msg.type === 'aishot-selection') {
    post({
      ...base,
      type: 'aishot-selection',
      selected: cap(msg.selected, LIMITS.selected),
      context: cap(msg.context, LIMITS.context),
      heading: cap(msg.heading, LIMITS.heading),
      description: cap(msg.description, LIMITS.description),
    });
  } else if (msg.type === 'aishot-page') {
    if (sender.frameId) return; // top frame only
    post({
      ...base,
      type: 'aishot-page',
      context: cap(msg.context, LIMITS.context),
      headings: cap(msg.headings, LIMITS.headings),
      lang: cap(msg.lang, LIMITS.lang),
      description: cap(msg.description, LIMITS.description),
    });
  } else if (msg.type === 'aishot-mail') {
    const msgs = Array.isArray(msg.msgs) ? msg.msgs.slice(-LIMITS.msgs) : [];
    post({
      ...base,
      type: 'aishot-mail',
      selected: cap(msg.selected, LIMITS.selected),
      subject: cap(msg.subject, LIMITS.subject),
      messages: msgs.map(m => ({
        from: cap(m?.from, LIMITS.from),
        date: cap(m?.date, LIMITS.date),
        body: cap(m?.body, LIMITS.body),
        full: !!m?.full,
      })),
    });
  }
});

// Open tabs: titles and origin + path only, never incognito, debounced.
let tabsTimer = 0;
function sendTabs() {
  tabsTimer = 0;
  api.tabs.query({}).then(tabs => {
    const list = tabs
      .filter(t => !t.incognito)
      .slice(0, LIMITS.tabs)
      .map(t => ({
        title: cap(t.title, LIMITS.title),
        url: cleanUrl(t.url || ''),
        active: !!t.active,
        window_id: t.windowId ?? -1,
        audible: !!t.audible,
      }));
    post({type: 'aishot-tabs', tabs: list});
  }).catch(() => {});
}
function scheduleTabs() {
  if (tabsTimer) clearTimeout(tabsTimer);
  tabsTimer = setTimeout(sendTabs, 500);
}
if (api.tabs) {
  api.tabs.onActivated.addListener(scheduleTabs);
  api.tabs.onUpdated.addListener((_id, info) => {
    if (info.title || info.url || info.status === 'complete' || 'audible' in info) scheduleTabs();
  });
  api.tabs.onRemoved.addListener(scheduleTabs);
  api.windows?.onFocusChanged?.addListener(scheduleTabs);
  scheduleTabs();
}

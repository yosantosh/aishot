// Relays page-context messages from content scripts to the AIShot native host.
const HOST = 'io.github.aishot.webcontext';
let port = null;

function getPort() {
  if (port) return port;
  try {
    port = chrome.runtime.connectNative(HOST);
    port.onDisconnect.addListener(() => {
      void chrome.runtime.lastError;
      port = null;
    });
  } catch (_e) {
    port = null;
  }
  return port;
}

// Field caps, matching the desktop app's limits.
const LIMITS = {selected: 8000, context: 24000, heading: 200, title: 300, url: 500, description: 400};

function cap(v, n) {
  return typeof v === 'string' ? v.slice(0, n) : '';
}

chrome.runtime.onMessage.addListener((msg, sender) => {
  // Only our own content script, in a normal (non-incognito) tab, may send page context.
  if (sender.id !== chrome.runtime.id || !sender.tab || sender.tab.incognito) return;
  if (!msg || msg.type !== 'aishot-selection') return;
  const p = getPort();
  if (!p) return;
  try {
    p.postMessage({
      type: 'aishot-selection',
      selected: cap(msg.selected, LIMITS.selected),
      context: cap(msg.context, LIMITS.context),
      heading: cap(msg.heading, LIMITS.heading),
      title: cap(msg.title, LIMITS.title),
      tab_title: cap(sender.tab.title || msg.title, LIMITS.title),
      url: cap(msg.url, LIMITS.url),
      description: cap(msg.description, LIMITS.description),
    });
  } catch (_e) {
    port = null;
  }
});

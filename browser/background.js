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

chrome.runtime.onMessage.addListener((msg, sender) => {
  if (!msg || msg.type !== 'aishot-selection') return;
  const p = getPort();
  if (!p) return;
  try {
    p.postMessage({...msg, tab_title: sender.tab?.title || msg.title || ''});
  } catch (_e) {
    port = null;
  }
});

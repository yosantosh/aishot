// Captures the readable page section around the user's text selection.
// Text is only sent to the local AIShot daemon (via the native host) and kept in memory there.
(() => {
  const MIN_SEL = 2;
  const MAX_SEL = 8000;
  const SECTION_MAX = 24000; // ~6k tokens: whole section is sent when it fits
  const SIDE_CHARS = 6000; // otherwise ±6k chars around the selection
  const BLOCK_SELECTOR = 'article,[role="article"],main,[role="main"],section,li,td,blockquote,figure';
  let timer = 0;
  let lastSent = '';

  function textOf(el) {
    return (el && (el.innerText || el.textContent) || '').replace(/\n{3,}/g, '\n\n').trim();
  }

  // Climb from the selection to the smallest container that holds the whole "item"
  // (post, comment, article, table cell...), stopping before it becomes the entire page.
  function findContainer(node, selLen) {
    let el = node.nodeType === Node.ELEMENT_NODE ? node : node.parentElement;
    let best = el;
    let bestLen = textOf(el).length;
    while (el && el !== document.body && el !== document.documentElement) {
      const len = textOf(el).length;
      if (len > SECTION_MAX * 1.5) break;
      best = el;
      bestLen = len;
      // A semantic item boundary with enough text beyond the selection is the natural stop
      if (el.matches(BLOCK_SELECTOR) && len >= Math.max(400, selLen * 3)) break;
      el = el.parentElement;
    }
    return {el: best, len: bestLen};
  }

  function nearestHeading(el) {
    let cur = el;
    for (let hops = 0; cur && hops < 40; hops++) {
      let sib = cur.previousElementSibling;
      while (sib) {
        const h = sib.matches('h1,h2,h3') ? sib : sib.querySelector?.('h1,h2,h3');
        if (h && textOf(h)) return textOf(h).slice(0, 200);
        sib = sib.previousElementSibling;
      }
      cur = cur.parentElement;
    }
    return textOf(document.querySelector('h1')).slice(0, 200);
  }

  function windowAround(full, sel) {
    if (full.length <= SECTION_MAX) return full;
    const probe = sel.slice(0, 80);
    let idx = full.indexOf(probe);
    if (idx < 0) idx = Math.floor(full.length / 2);
    const start = Math.max(0, idx - SIDE_CHARS);
    const end = Math.min(full.length, idx + sel.length + SIDE_CHARS);
    return (start > 0 ? '… ' : '') + full.slice(start, end) + (end < full.length ? ' …' : '');
  }

  function capture() {
    timer = 0;
    const sel = window.getSelection();
    if (!sel || sel.rangeCount === 0 || sel.isCollapsed) return;
    const text = sel.toString().trim();
    if (text.length < MIN_SEL || text === lastSent) return;
    // Never read from password fields or autocomplete-protected inputs
    const anchor = sel.anchorNode?.parentElement;
    const active = document.activeElement;
    if (anchor?.closest('input[type="password"]')) return;
    if (active?.matches?.('input[type="password"],[autocomplete="current-password"],[autocomplete="new-password"],[autocomplete="one-time-code"],[autocomplete^="cc-"]')) return;
    lastSent = text;

    const range = sel.getRangeAt(0);
    const {el} = findContainer(range.commonAncestorContainer, text.length);
    const section = windowAround(textOf(el), text);
    const meta = document.querySelector('meta[name="description"],meta[property="og:description"]');
    try {
      chrome.runtime.sendMessage({
        type: 'aishot-selection',
        selected: text.slice(0, MAX_SEL),
        context: section,
        heading: nearestHeading(el),
        title: document.title || '',
        // Origin + path only: query strings and fragments often carry tokens or personal ids.
        url: location.origin + location.pathname,
        description: (meta?.content || '').slice(0, 400),
        ts: Date.now(),
      });
    } catch (_e) {
      // Extension reloaded; ignore until page refresh
    }
  }

  function schedule() {
    if (timer) clearTimeout(timer);
    timer = setTimeout(capture, 120);
  }

  document.addEventListener('mouseup', schedule, true);
  document.addEventListener('keyup', e => {
    if (e.shiftKey || e.key === 'Shift' || ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'a')) schedule();
  }, true);
  document.addEventListener('selectionchange', () => {
    const s = window.getSelection();
    if (!s || s.isCollapsed) lastSent = '';
  });
})();

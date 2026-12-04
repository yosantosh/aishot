// AIShot page context. Runs in normal tabs only (the background script drops incognito).
// Text goes only to the local AIShot app through the native host and stays in its memory.
//
// Sends three kinds of message:
// - "aishot-selection": the selected text and the readable section around it (on mouse-up).
// - "aishot-page": the page's main content, headings, language, and description, so Quick
//   Ask about a page works without selecting anything (when the tab becomes visible, and
//   after the page settles).
// - "aishot-mail": on webmail (Gmail, Outlook on the web, Yahoo, Proton, Zoho, iCloud,
//   Fastmail), the open message and the other messages of its thread, read from the page.
(() => {
  if (window.__aishotLoaded) return;
  window.__aishotLoaded = true;
  const api = globalThis.browser ?? globalThis.chrome;

  const MIN_SEL = 2;
  const MAX_SEL = 8000;
  const SECTION_MAX = 24000; // ~6k tokens: whole section is sent when it fits
  const SIDE_CHARS = 6000; // otherwise ±6k chars around the selection
  const PAGE_MAX = 24000;
  const MAIL_MSG_MAX = 6000;
  const MAIL_MAX_MSGS = 12;
  const BLOCK_SELECTOR = 'article,[role="article"],main,[role="main"],section,li,td,blockquote,figure';
  const SKIP_SELECTOR = 'nav,header,footer,aside,form,[role="navigation"],[role="banner"],[role="contentinfo"],[role="complementary"],[aria-hidden="true"],script,style,noscript,svg';
  const SECRET_INPUT = 'input[type="password"],[autocomplete="current-password"],[autocomplete="new-password"],[autocomplete="one-time-code"],[autocomplete^="cc-"]';
  let timer = 0;
  let lastSent = '';

  function textOf(el) {
    return (el && (el.innerText || el.textContent) || '').replace(/\n{3,}/g, '\n\n').trim();
  }

  function send(msg) {
    try {
      // MV3 returns a promise; the background never replies, so swallow its rejection.
      api.runtime.sendMessage(msg)?.catch?.(() => {});
    } catch (_e) {
      // Extension reloaded; ignore until page refresh
    }
  }

  // Origin + path only: query strings and fragments often carry tokens or personal ids.
  function pageUrl() {
    return location.origin + location.pathname;
  }

  function description() {
    const meta = document.querySelector('meta[name="description"],meta[property="og:description"]');
    return (meta?.content || '').slice(0, 400);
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

  // ------------------------------------------------------------------
  // Main content (readability-style): the block with the most paragraph text and the
  // fewest links, without navigation, headers, footers, sidebars, or forms.
  // ------------------------------------------------------------------
  function cleanText(root) {
    const clone = root.cloneNode(true);
    clone.querySelectorAll(SKIP_SELECTOR).forEach(n => n.remove());
    clone.querySelectorAll('input,textarea,select').forEach(n => n.remove());
    // innerText needs layout; the clone isn't attached, so use textContent per block.
    const blocks = [];
    clone.querySelectorAll('h1,h2,h3,h4,p,li,pre,blockquote,td,th,figcaption,dd,dt').forEach(n => {
      if (n.querySelector('p,li,pre,blockquote')) return; // the inner blocks are taken instead
      const t = (n.textContent || '').replace(/\s+/g, ' ').trim();
      if (t) blocks.push(/^H[1-4]$/.test(n.tagName) ? `\n## ${t}` : t);
    });
    const text = blocks.join('\n').trim();
    return text || (clone.textContent || '').replace(/\s+/g, ' ').trim();
  }

  // textContent, not innerText: no layout, so scoring stays cheap on big pages.
  function score(el) {
    const len = (el.textContent || '').length;
    if (len < 200) return 0;
    let linkChars = 0;
    const links = el.getElementsByTagName('a');
    for (let i = 0; i < links.length && i < 400; i++) linkChars += (links[i].textContent || '').length;
    const paras = el.getElementsByTagName('p').length;
    return (len - linkChars * 2) * (1 + Math.min(paras, 30) / 10);
  }

  function mainContent() {
    const explicit = document.querySelector('article,[role="main"],main');
    let best = explicit;
    let bestScore = explicit ? score(explicit) : 0;
    // Pages without semantic tags: try the parents of the first 300 paragraphs.
    const seen = new Set();
    const paras = document.getElementsByTagName('p');
    for (let i = 0; i < paras.length && i < 300; i++) {
      for (let el = paras[i].parentElement, d = 0; el && el !== document.body && d < 3; el = el.parentElement, d++) {
        if (seen.has(el)) continue;
        seen.add(el);
        const s = score(el);
        if (s > bestScore * 1.2) { best = el; bestScore = s; }
      }
    }
    const root = best || document.body;
    // Cloning a huge body is slow: past ~2 MB of text, take plain text instead.
    if ((root.textContent || '').length > 2000000) {
      return (root.textContent || '').replace(/\s+/g, ' ').trim().slice(0, PAGE_MAX);
    }
    return cleanText(root).slice(0, PAGE_MAX);
  }

  function headings() {
    const out = [];
    document.querySelectorAll('h1,h2,h3').forEach(h => {
      if (out.length >= 40 || h.closest(SKIP_SELECTOR)) return;
      const t = textOf(h).replace(/\s+/g, ' ').slice(0, 160);
      if (t) out.push(`${h.tagName.toLowerCase()}: ${t}`);
    });
    return out.join('\n');
  }

  // ------------------------------------------------------------------
  // Webmail: the open thread from the page. Gmail has stable classes; other webmail is read
  // through ARIA roles. Nothing runs on non-mail sites.
  // ------------------------------------------------------------------
  const MAIL_HOSTS = /^(mail\.google\.com|outlook\.(live|office|office365)\.com|outlook\.cloud\.microsoft|mail\.yahoo\.com|mail\.proton\.me|mail\.zoho\.(com|in|eu)|www\.icloud\.com|(app\.)?fastmail\.com)$/;
  function isMailPage() {
    return location.protocol === 'https:' && MAIL_HOSTS.test(location.hostname) &&
      (location.hostname !== 'www.icloud.com' || location.pathname.startsWith('/mail'));
  }

  function gmailThread() {
    const subject = textOf(document.querySelector('h2.hP'));
    const msgs = [];
    document.querySelectorAll('div.adn, div.kv, div.h7').forEach(m => {
      const from = m.querySelector('span.gD');
      const date = m.querySelector('span.g3');
      const body = m.querySelector('div.a3s') || m.querySelector('span.y2');
      const text = textOf(body);
      if (!text) return;
      msgs.push({
        from: (from?.getAttribute('email') ? `${textOf(from)} <${from.getAttribute('email')}>` : textOf(from)).slice(0, 200),
        date: (date?.getAttribute('title') || textOf(date)).slice(0, 80),
        body: text.slice(0, MAIL_MSG_MAX),
        // Collapsed messages show only a snippet.
        full: !!m.querySelector('div.a3s'),
      });
    });
    return {subject, msgs};
  }

  function ariaThread() {
    // Outlook on the web, Yahoo, Proton, Zoho, iCloud, Fastmail: the reading pane is a
    // region or main landmark; each message is a listitem/article/document inside it.
    const pane = document.querySelector('[aria-label*="Reading" i],[data-app-section="ConversationContainer"],[role="main"]');
    if (!pane) return {subject: '', msgs: []};
    const subject = textOf(pane.querySelector('[role="heading"],h1,h2')).slice(0, 300);
    const msgs = [];
    pane.querySelectorAll('[role="document"],[role="article"],article,[aria-label^="Message"]').forEach(m => {
      if (m.parentElement?.closest('[role="document"],[role="article"],article')) return;
      const text = textOf(m);
      if (text.length < 20) return;
      msgs.push({from: '', date: '', body: text.slice(0, MAIL_MSG_MAX), full: true});
    });
    return {subject, msgs};
  }

  function mailThread() {
    if (!isMailPage()) return null;
    const t = location.hostname === 'mail.google.com' ? gmailThread() : ariaThread();
    if (!t.msgs.length) return null;
    return {subject: t.subject.slice(0, 300), msgs: t.msgs.slice(-MAIL_MAX_MSGS)};
  }

  // ------------------------------------------------------------------

  function secretFocused(sel) {
    const anchor = sel?.anchorNode?.parentElement;
    if (anchor?.closest('input[type="password"]')) return true;
    return !!document.activeElement?.matches?.(SECRET_INPUT);
  }

  function capture() {
    timer = 0;
    const sel = window.getSelection();
    if (!sel || sel.rangeCount === 0 || sel.isCollapsed) return;
    const text = sel.toString().trim();
    if (text.length < MIN_SEL || text === lastSent) return;
    if (secretFocused(sel)) return;
    lastSent = text;

    const range = sel.getRangeAt(0);
    const {el} = findContainer(range.commonAncestorContainer, text.length);
    const section = windowAround(textOf(el), text);
    send({
      type: 'aishot-selection',
      selected: text.slice(0, MAX_SEL),
      context: section,
      heading: nearestHeading(el),
      title: document.title || '',
      url: pageUrl(),
      description: description(),
      ts: Date.now(),
    });
    const mail = mailThread();
    if (mail) send({type: 'aishot-mail', ...mail, selected: text.slice(0, MAX_SEL), url: pageUrl()});
  }

  let pageTimer = 0;
  let lastPageKey = '';
  let lastCheap = '';
  function snapshotPage() {
    pageTimer = 0;
    if (window.top !== window || document.visibilityState !== 'visible') return;
    if (secretFocused(window.getSelection())) return;
    // Unchanged page (same address, same amount of text): skip the scan. Focus events fire
    // often; the AIShot app keeps the earlier snapshot.
    const cheap = location.href + '|' + (document.body?.textContent || '').length;
    if (cheap === lastCheap) return;
    lastCheap = cheap;
    const content = mainContent();
    const key = location.href + '|' + content.length + '|' + content.slice(0, 200);
    if (key === lastPageKey || content.length < 80) return;
    lastPageKey = key;
    send({
      type: 'aishot-page',
      title: document.title || '',
      url: pageUrl(),
      lang: (document.documentElement.lang || '').slice(0, 20),
      description: description(),
      headings: headings(),
      context: content,
      ts: Date.now(),
    });
    const mail = mailThread();
    if (mail) send({type: 'aishot-mail', ...mail, selected: '', url: pageUrl()});
  }

  function schedulePage(ms) {
    if (pageTimer) clearTimeout(pageTimer);
    pageTimer = setTimeout(snapshotPage, ms);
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
  // Page snapshots come from the top frame only (iframes, ads included, send selections only).
  if (window.top === window) {
    document.addEventListener('visibilitychange', () => schedulePage(400));
    window.addEventListener('focus', () => schedulePage(400));
    // Single-page apps (Gmail, YouTube) change content without a reload.
    let lastHref = location.href;
    setInterval(() => {
      if (document.visibilityState !== 'visible') return;
      if (location.href !== lastHref) { lastHref = location.href; schedulePage(1200); }
    }, 1000);
    schedulePage(1500);
  }
})();

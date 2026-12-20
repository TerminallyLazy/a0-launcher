// Executed by Wry at document start, only in this Instance's top-level page.
// These are one-way browser observations. No Launcher methods or credentials
// are installed in the page.
function observeInstance(origin, eventKey, isMac) {
  'use strict';
  if (window !== window.top || location.origin !== origin) return;
  const post = window.ipc.postMessage.bind(window.ipc);
  const encode = JSON.stringify;
  // Never pass the observation token to a page-defined Object.prototype.toJSON.
  const notify = (type, data) => post(encode({ __proto__: null, type, eventKey, ...data }));

  // The key must be left alone synchronously if Launcher has no action.
  // This write-only hint controls local filtering only. A page cannot read
  // sibling state or invoke anything, and the worker rechecks each shortcut.
  let limit = 0; // 0 hidden, 1 detached (reload/zoom only), 2..9 attached
  Object.defineProperty(window, '__a0ShortcutLimit', {
    set(value) { if (typeof value === 'number' && value >= 0 && value <= 9) limit = value; }
  });

  function keydown(event) {
    if (!limit || !event.isTrusted || event.defaultPrevented || event.altKey || event.isComposing) return;
    const { key, code, ctrlKey: control, metaKey: meta, shiftKey: shift } = event;
    const modifier = isMac ? meta && !control : control && !meta;
    const cycle = limit > 1 && control && !meta && key === 'Tab';
    const digit = /^Digit([1-9])$/.exec(code)?.[1] || key;
    const number = limit > 1 && modifier && !shift && /^[1-9]$/.test(digit) && Number(digit) <= limit;
    const zoom = modifier && (['+', '=', '-'].includes(key) || (!shift && key === '0')
      || ['NumpadAdd', 'NumpadSubtract'].includes(code));
    if (!cycle && !number && !zoom && key !== 'F5') return;
    event.preventDefault();
    event.stopImmediatePropagation();
    notify('shortcut', { key, code, control, meta, shift });
  }

  let last = '';
  let current;
  async function favicon() {
    const href = document.querySelector('link[rel~="icon" i]')?.href || '/favicon.ico';
    if (href === last || href.length > 96 * 1024) return;
    last = href;
    current?.abort();
    const controller = current = new AbortController();
    const timer = setTimeout(() => controller.abort(), 5000);
    try {
      const url = new URL(href, location.href);
      if (url.protocol === 'data:') {
        if (!/^data:image\//i.test(href)) return;
      } else if (!['http:', 'https:'].includes(url.protocol) || url.origin !== origin || url.username || url.password) {
        return;
      }
      const response = await fetch(url, {
        credentials: 'same-origin', redirect: 'error', signal: controller.signal
      });
      const type = response.headers.get('content-type')?.split(';')[0].trim().toLowerCase();
      if (!response.ok || !type?.startsWith('image/')) {
        await response.body?.cancel();
        return;
      }
      const reader = response.body.getReader();
      const parts = [];
      let size = 0;
      while (true) {
        const { value, done } = await reader.read();
        if (done) break;
        size += value.length;
        if (size > 64 * 1024) return await reader.cancel();
        parts.push(value);
      }
      const file = new FileReader();
      file.onload = () => {
        if (controller === current && !controller.signal.aborted) notify('favicon', { favicon: file.result });
      };
      file.readAsDataURL(new Blob(parts, { type }));
    } catch {
      // The tab retains its Agent Zero fallback.
    } finally {
      clearTimeout(timer);
    }
  }

  const listen = window.addEventListener.bind(window);
  const icons = new MutationObserver(favicon);
  let readySent = false;
  let wordmarkStyle;
  function ready() {
    // WKWebView clips the final O of the expanded SVG mask at fractional
    // heights. Fit it to whole CSS pixels, including after splash replacement.
    if (isMac && document.head && !wordmarkStyle?.isConnected) {
      wordmarkStyle = document.createElement('style');
      wordmarkStyle.textContent = `
        #sidebar-header-panel #logo-bar .logo-container > #a0-logo.logo-expanded {
          height: 27px;
          height: round(up, 100%, 1px);
        }`;
      document.head.append(wordmarkStyle);
    }
    if (!readySent) {
      readySent = true;
      notify('ready');
    }
    if (document.head) icons.observe(document.head, {
      subtree: true, childList: true, attributes: true, attributeFilter: ['href', 'rel']
    });
    void favicon();
  }

  function onLoad(event) {
    if (event.isTrusted) ready();
  }

  function onPageShow(event) {
    if (event.isTrusted && event.persisted) notify('ready');
  }

  function bindDocument() {
    listen('keydown', keydown, true);
    listen('pageshow', onPageShow);
    if (document.readyState === 'complete' && document.documentElement) ready();
    else listen('load', onLoad, { once: true });
  }

  // Agent Zero calls document.open/write/close to replace its splash. That
  // removes window listeners but preserves the Document and the tab's lease.
  // Watch only direct children, never the chat DOM or its individual messages.
  new MutationObserver(records => {
    if (!records.some(record => record.removedNodes.length)) return;
    icons.disconnect();
    current?.abort();
    last = '';
    bindDocument();
  }).observe(document, { childList: true });
  bindDocument();
}

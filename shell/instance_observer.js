// Executed by Wry at document start, only in this Instance's top-level page.
// These are one-way browser observations. No Launcher methods or credentials
// are installed in the page.
function observeInstance(origin, eventKey, isMac) {
  'use strict';
  if (window !== window.top || location.origin !== origin) return;
  const post = window.ipc.postMessage.bind(window.ipc);
  const encode = JSON.stringify;
  const notify = (type, data) => post(encode({ type, eventKey, ...data }));

  window.addEventListener('keydown', event => {
    if (!event.isTrusted || event.defaultPrevented || event.altKey) return;
    const { key, code, ctrlKey: control, metaKey: meta, shiftKey: shift } = event;
    const modifier = isMac ? meta && !control : control && !meta;
    const cycle = control && !meta && key === 'Tab';
    const number = modifier && !shift && (/^Digit[1-9]$/.test(code) || /^[1-9]$/.test(key));
    const zoom = modifier && (['+', '=', '-'].includes(key) || (!shift && key === '0')
      || ['NumpadAdd', 'NumpadSubtract'].includes(code));
    if (!cycle && !number && !zoom && key !== 'F5') return;
    event.preventDefault();
    event.stopImmediatePropagation();
    notify('shortcut', { key, code, control, meta, shift });
  }, true);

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

  window.addEventListener('load', event => {
    if (!event.isTrusted) return;
    notify('ready');
    void favicon();
    if (document.head) new MutationObserver(favicon).observe(document.head, {
      subtree: true, childList: true, attributes: true, attributeFilter: ['href', 'rel']
    });
  }, { once: true });
  window.addEventListener('pageshow', event => {
    if (event.isTrusted && event.persisted) notify('ready');
  });
}

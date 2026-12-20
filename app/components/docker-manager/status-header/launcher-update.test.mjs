import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { registerHooks } from 'node:module';
import { test } from 'node:test';
import { runInNewContext } from 'node:vm';

test('Continue preserves a verified update and keeps its actions independent of Refresh', async t => {
  // Resolve browser-root imports against app/ while exercising the real store and renderer.
  const app = new URL('../../../', import.meta.url);
  const hooks = registerHooks({
    resolve(specifier, context, next) {
      return next(specifier.startsWith('/a0ui/') ? new URL('.' + specifier, app).href : specifier, context);
    }
  });
  t.after(() => {
    hooks.deregister();
    delete globalThis.window;
    delete globalThis.document;
  });
  let ready, refresh;
  const calls = [];
  const update = {
    classList: { toggle(name, value) { update[name] = value; } },
    setAttribute(name, value) { this[name] = value; }
  };
  const refreshBtn = { dataset: {}, addEventListener(type, fn) { if (type === 'click') refresh = fn; } };
  globalThis.document = {
    body: { dataset: {} },
    addEventListener(type, fn) { if (type === 'DOMContentLoaded') ready = fn; },
    getElementById: id => ({ launcherUpdateBtn: update, refreshBtn }[id] || null),
    querySelectorAll: () => [],
    querySelector: () => null
  };
  const publish = payload => window.__a0Receive({ type: 'event', action: 'launcher-update-status', payload });
  const ipc = {
    postMessage(raw) {
      const { id, action, payload } = JSON.parse(raw);
      let result = null;
      if (action === 'get-launcher-update-status') {
        // The transfer completes before the earlier status read arrives.
        publish({ state: 'downloaded', button: 'Open installer', version: 'v1.12' });
        result = { state: 'downloading', progress: 0.4 };
      } else if (action === 'docker-manager:refresh') {
        calls.push(['refresh', payload.forceRefresh]);
        result = { onboarding: 'complete', lastSyncedAt: new Date().toISOString() };
      } else if (action.includes('launcher-update')) {
        calls.push([action, payload]);
      }
      window.__a0Receive({ type: 'reply', id, payload: result });
    }
  };
  globalThis.window = Object.assign(new EventTarget(), { crypto, ipc, setTimeout, clearTimeout });
  window.top = window;
  const url = 'a0app://content/index.html';
  const preload = await readFile(new URL('../shell/preload.js', app), 'utf8');
  const install = runInNewContext(preload, { window, document, location: { href: url }, URLSearchParams, CustomEvent });
  install({ url, token: 'fixture' });
  await import('../../../docker_manager.js');
  await import('./status-header.js');
  window.toastFrontendError = message => calls.push(['error', message]);
  window.toastFrontendInfo = message => calls.push(['info', message]);
  await ready();
  assert.equal(update.textContent, 'Open installer');
  assert.equal(update.disabled, false);
  assert.deepEqual(calls, [['refresh', false]]);
  await update.onclick();
  publish({ state: 'error', message: 'Could not install this update.' });
  await update.onclick();
  publish({ state: 'update-available', message: 'Launcher v1.12 is available.' });
  assert.equal(update.textContent, 'Download update');
  await update.onclick();
  publish({ state: 'downloading', progress: 0.42 });
  assert.equal(update.textContent, 'Downloading 42%');
  assert.equal(update.disabled, true);
  assert.equal(update.onclick, null);
  publish({ state: 'downloaded', button: 'Install and restart' });
  await refresh();
  assert.equal(update.textContent, 'Install and restart');
  assert.deepEqual(calls, [
    ['refresh', false], ['install-launcher-update', undefined], ['error', 'Could not install this update.'],
    ['check-launcher-update', undefined], ['info', 'Launcher v1.12 is available.'],
    ['download-launcher-update', undefined], ['refresh', true]
  ]);
  publish({ state: 'disabled' });
  assert.equal(update['is-hidden'], true);
  assert.equal(update.tabIndex, -1);
});

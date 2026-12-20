'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const http = require('node:http');
const { EventEmitter, once } = require('node:events');
const { readFileSync } = require('node:fs');
const vm = require('node:vm');
const { InstanceBrowser } = require('./instance_browser');

function transport(createResult = true) {
  const events = new EventEmitter();
  const calls = [];
  return {
    calls,
    events,
    on(name, listener) {
      events.on(name, listener);
      return () => events.off(name, listener);
    },
    request(action, data) {
      calls.push({ action, data });
      events.emit('request', action, data);
      return Promise.resolve(action === 'instance.create' ? createResult : true);
    },
    send(id, type, payload) { events.emit('instance.event', { id, type, ...payload }); }
  };
}

async function loginServer(t, redirect) {
  const requests = [];
  const server = http.createServer(async (request, response) => {
    let data = '';
    for await (const chunk of request) data += chunk;
    requests.push({ method: request.method, url: request.url, data });
    response.writeHead(302, { Location: redirect, 'Set-Cookie': 'session=fixture; HttpOnly; Path=/' });
    response.end();
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  t.after(() => server.close());
  return { url: 'http://127.0.0.1:' + server.address().port + '/a0', requests };
}

test('sign-in sends one POST, hands off cookies, and recovers at most once after a restart', async t => {
  const { url, requests } = await loginServer(t, '/a0');
  const target = { kind: 'local', containerId: 'fixture', url };
  const native = transport();
  const browser = new InstanceBrowser('tab', target, async () => ({
    username: 'fixture', password: 'test-password'
  }), native);
  t.after(() => browser.close());
  const created = once(native.events, 'request');
  const ready = browser.open();
  const [action, data] = await created;
  assert.equal(action, 'instance.create');
  assert.deepEqual(data.cookies, ['session=fixture; HttpOnly; Path=/']);
  assert.equal(JSON.stringify(data).includes('test-password'), false);
  assert.equal(requests.length, 1);
  assert.equal(requests[0].method, 'POST');
  assert.equal(requests[0].url, '/login');
  assert.equal(new URLSearchParams(requests[0].data).get('next'), '/a0');
  native.send('tab', 'loaded', { url });
  await ready;

  const retry = once(native.events, 'request');
  const login = new URL('/login', url).href;
  native.send('tab', 'loading', { url: login });
  native.send('tab', 'loaded', { url: login });
  const [, recovery] = await retry;
  assert.equal(recovery.action, 'navigate');
  assert.equal(recovery.url, url);
  native.send('tab', 'loading', { url: login });
  native.send('tab', 'loaded', { url: login });
  assert.equal(requests.length, 2);
  assert.equal(browser.getURL(), login);
  await assert.rejects(browser.navigate({ ...target, containerId: 'other' }), /changed/);
  await assert.rejects(browser.navigate({ ...target, url: 'https://other.example' }), /changed/);
  assert.equal(native.calls.length, 2);
});

test('a credential POST cannot follow a redirect to another origin or import its cookies', async t => {
  const { url, requests } = await loginServer(t, 'http://127.0.0.1:1/foreign');
  const target = { kind: 'local', containerId: 'fixture', url };
  const native = transport();
  const browser = new InstanceBrowser('tab', target, null, native);
  t.after(() => browser.close());
  const created = once(native.events, 'request');
  const ready = browser.open(target, { username: 'fixture', password: 'fixture' });
  const [, data] = await created;
  assert.deepEqual(data.cookies, []);
  assert.equal(requests.length, 1);
  native.send('tab', 'loaded', { url });
  await ready;
});

test('late sign-in and asynchronous page replies cannot resume a closed or navigated tab', async () => {
  const url = 'https://example.test/ui';
  const target = { kind: 'remote', instanceId: 'fixture', url };
  const native = transport();
  let resume;
  const stale = new InstanceBrowser('old', target, () => new Promise(resolve => { resume = resolve; }), native);
  const pending = stale.open();
  stale.close();
  resume({ username: 'fixture', password: 'fixture' });
  await assert.rejects(pending, /closed/);
  assert.equal(native.calls.length, 0);

  const browser = new InstanceBrowser('tab', target, null, native);
  const created = once(native.events, 'request');
  const ready = browser.open();
  await created;
  native.send('tab', 'loaded', { url });
  await ready;
  const result = browser.executeJavaScript('Promise.resolve(true)');
  const { requestId } = native.calls.at(-1).data;
  native.send('other', 'result', { requestId, url, value: 'unrelated' });
  native.send('tab', 'result', { requestId, url: 'https://other.example', value: 'wrong origin' });
  native.send('tab', 'result', { requestId, url, value: true });
  assert.equal(await result, true);
  const task = browser.executeJavaScript('Promise.resolve(false)');
  native.send('tab', 'loading', { url });
  await assert.rejects(task, /navigation/);
  native.send('tab', 'destroyed');
  browser.close();
  assert.equal(native.calls.filter(call => call.action === 'instance.close').length, 1);
  assert.equal(native.events.listenerCount('instance.event'), 0);
});

test('Instance key observer accepts only trusted shortcuts in the intended top frame', () => {
  const source = readFileSync(require.resolve('../../shell/instance_observer'), 'utf8');
  const listeners = {};
  const messages = [];
  const window = {
    addEventListener: (type, fn) => { listeners[type] = fn; },
    ipc: { postMessage: value => messages.push(JSON.parse(value)) }
  };
  const location = { origin: 'https://example.test' };
  const script = new vm.Script('(' + source + ')("https://example.test", "key", true)');
  script.runInNewContext({ window, location });
  assert.equal(listeners.keydown, undefined);
  window.top = window;
  script.runInNewContext({ window, location: { origin: 'https://other.test' } });
  assert.equal(listeners.keydown, undefined);
  assert.equal(Object.hasOwn(window, '__a0ShortcutLimit'), false);
  const document = { readyState: 'loading' };
  let replaceSplash;
  const context = vm.createContext({
    window, location, document,
    MutationObserver: class {
      constructor(callback) { this.callback = callback; }
      observe(target) { if (target === document) replaceSplash = this.callback; }
      disconnect() {}
    }
  });
  script.runInContext(context);
  vm.runInContext('Object.prototype.toJSON = function () { throw Error("page saw observation"); }', context);
  const press = (key, overrides = {}) => {
    let prevented = false;
    let stopped = false;
    listeners.keydown({
      key, code: '', isTrusted: true, preventDefault() { prevented = true; },
      stopImmediatePropagation() { stopped = true; }, ...overrides
    });
    assert.equal(prevented, stopped);
    return prevented;
  };
  assert.equal(press('F5'), false);
  window.__a0ShortcutLimit = 2;
  assert.equal(window.__a0ShortcutLimit, undefined);
  assert.equal(Object.getOwnPropertyDescriptor(window, '__a0ShortcutLimit').configurable, false);
  assert.equal(press('F5', { isTrusted: false }), false);
  assert.equal(press('x', { metaKey: true }), false);
  assert.equal(press('2', { ctrlKey: true }), false);
  assert.equal(press('2', { metaKey: true, isComposing: true }), false);
  assert.equal(press('9', { metaKey: true }), false);
  // document.open() removes window listeners, including the shortcut handler.
  delete listeners.keydown;
  window.addEventListener = () => assert.fail('The page must not receive observer callbacks.');
  replaceSplash([{ removedNodes: [{}] }]);
  assert.equal(press('2', { metaKey: true }), true);
  assert.equal(press('Tab', { ctrlKey: true, shiftKey: true }), true);
  window.__a0ShortcutLimit = 1;
  assert.equal(press('Tab', { ctrlKey: true }), false);
  assert.equal(press('1', { metaKey: true }), false);
  assert.equal(press('F5'), true);
  assert.equal(press('+', { metaKey: true }), true);
  window.__a0ShortcutLimit = 0;
  assert.equal(press('+', { metaKey: true }), false);
  assert.deepEqual(messages.map(message => message.key), ['2', 'Tab', 'F5', '+']);
  assert.ok(messages.every(message => message.type === 'shortcut' && message.eventKey === 'key'));
  for (const name of ['dockerManagerAPI', 'launcherAPI', 'electronAPI', 'require', '__a0Receive']) {
    assert.equal(Object.hasOwn(window, name), false, name);
  }
});

test('shortcut filtering updates only on eligibility changes and new documents', async t => {
  const url = 'https://example.test/';
  const native = transport();
  const browser = new InstanceBrowser('tab', { kind: 'remote', instanceId: 'one', url }, null, native);
  t.after(() => browser.close());
  const created = once(native.events, 'request');
  const ready = browser.open();
  await created;
  native.send('tab', 'loaded', { url });
  await ready;
  browser.setShortcutLimit(2);
  browser.setShortcutLimit(2);
  browser.setShortcutLimit(1);
  native.send('tab', 'loading', { url });
  native.send('tab', 'loaded', { url });
  browser.setShortcutLimit(1);
  assert.deepEqual(native.calls.slice(1).map(call => call.data), [2, 1, 1].map(limit => ({
    id: 'tab', action: 'shortcuts', limit
  })));
});

test('the first page gets its full load timeout after Rune mounts the Instance', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const mount = Promise.withResolvers();
  const native = transport(mount.promise);
  const target = { kind: 'remote', instanceId: 'one', url: 'https://example.test/' };
  const browser = new InstanceBrowser('tab', target, null, native);
  t.after(() => browser.close());
  const events = [];
  browser.on('event', event => events.push(event.type));
  const requested = once(native.events, 'request');
  const failed = assert.rejects(browser.open(), /Could not load/);
  assert.equal((await requested)[0], 'instance.create');

  t.mock.timers.tick(60_000);
  assert.deepEqual(events, []);
  mount.resolve(true);
  await mount.promise;
  t.mock.timers.tick(29_999);
  assert.deepEqual(events, []);
  t.mock.timers.tick(1);
  await failed;
  assert.deepEqual(events, ['failed']);
});

test('a stalled sign-in times out and a later reload failure does not leave the tab loading', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const server = http.createServer();
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  t.after(() => { server.closeAllConnections(); server.close(); });
  const url = 'http://127.0.0.1:' + server.address().port + '/a0';
  const native = transport();
  const browser = new InstanceBrowser('tab', { kind: 'local', containerId: 'abc123', url },
    async () => ({ username: 'fixture', password: 'fixture' }), native);
  t.after(() => browser.close());

  const request = once(server, 'request');
  const created = once(native.events, 'request');
  const ready = browser.open();
  browser.focus();
  await request;
  t.mock.timers.tick(14_999);
  assert.equal(native.calls.length, 0);
  t.mock.timers.tick(1);
  const [action, data] = await created;
  assert.equal(action, 'instance.create');
  assert.deepEqual(data.cookies, []);
  native.send('tab', 'loaded', { url });
  await ready;

  const events = [];
  browser.on('event', event => events.push(event.type));
  browser.reloadIgnoringCache();
  assert.equal(native.calls.at(-1).data.action, 'reload');
  native.send('tab', 'loading', { url });
  t.mock.timers.tick(30_000);
  assert.deepEqual(events, ['loading', 'failed']);
});

test('the Instance document fetches only same-origin or inline icons and bounds image bytes', async () => {
  const source = readFileSync(require.resolve('../../shell/instance_observer'), 'utf8');
  const listeners = {};
  const messages = [];
  const requests = [];
  const location = { origin: 'https://example.test', href: 'https://example.test/ui' };
  const link = { href: 'https://example.test/icon.png' };
  const window = {
    addEventListener: (type, fn) => { listeners[type] = fn; },
    ipc: { postMessage: value => messages.push(JSON.parse(value)) }
  };
  window.top = window;
  let update;
  let replaced;
  let response;
  const script = new vm.Script('(' + source + ')(location.origin, "fixture", false)');
  script.runInNewContext({
    window, location, document: { head: {}, querySelector: () => link },
    URL, AbortController, setTimeout, clearTimeout, Blob,
    MutationObserver: class {
      constructor(fn) { this.fn = fn; }
      observe(target, options) {
        if (options.subtree) update = this.fn;
        else replaced = this.fn;
      }
      disconnect() { update = null; }
    },
    FileReader: class {
      async readAsDataURL(blob) {
        this.result = 'data:' + blob.type + ';base64,' + Buffer.from(await blob.arrayBuffer()).toString('base64');
        this.onload();
      }
    },
    fetch: async (url, options) => {
      requests.push({ url, options });
      if (url.protocol === 'data:') return fetch(url, options);
      return response;
    }
  });
  response = new Response('fixture', { headers: { 'Content-Type': 'image/png' } });
  listeners.load({ isTrusted: true });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(messages.at(-1).favicon, 'data:image/png;base64,' + Buffer.from('fixture').toString('base64'));
  assert.equal(requests[0].options.credentials, 'same-origin');
  assert.equal(requests[0].options.redirect, 'error');
  for (const href of [
    'https://other.example/icon.png', 'https://u:p@example.test/icon.png',
    'blob:https://example.test/abc', 'data:text/html,bad', 'file:///tmp/icon.png'
  ]) {
    link.href = href;
    await update();
  }
  assert.equal(requests.length, 1);
  for (const [name, value] of [
    ['oversize', new Response(new Uint8Array(65537), { headers: { 'Content-Type': 'image/png' } })],
    ['invalid', new Response('<html>')],
    ['missing', new Response('missing', { status: 404 })]
  ]) {
    link.href = '/icons/' + name;
    response = value;
    await update();
  }
  assert.equal(messages.length, 2);
  const svg = '<svg xmlns="http://www.w3.org/2000/svg"></svg>';
  link.href = 'data:image/svg+xml,' + encodeURIComponent(svg);
  delete listeners.load;
  replaced([{ removedNodes: [{}] }]);
  assert.equal(update, null);
  listeners.load({ isTrusted: true });
  assert.equal(messages.filter(message => message.type === 'ready').length, 1);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(messages.at(-1).favicon, 'data:image/svg+xml;base64,' + Buffer.from(svg).toString('base64'));
});

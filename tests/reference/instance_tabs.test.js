const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { EventEmitter } = require('node:events');
const { test } = require('node:test');

const {
  normalizeInstanceColor,
  normalizeInstanceFavicon,
  normalizeInstanceIcon,
  normalizeHttpUrl,
  instanceUiSectionUrl,
  instanceUiSectionScript,
  isAllowedLocalInstanceUrl,
  isAllowedRemoteInstanceUrl,
  isAllowedInstanceTabNavigationUrl,
  makeTabKey,
  webUiLoginRequestForTarget,
  instanceLoginRedirectSucceeded,
  instanceTabLoginRecoveryTarget,
  cliCredentialsAllowedForTarget,
  resolveInstanceCredentials,
  makeTabsSnapshot,
  reorderAttachedInstanceTabs,
  isInstanceTabReloadShortcut,
  instanceTabZoomDelta,
  instanceTabShortcutTarget,
  instanceShortcutAction
} = require('./instance_tabs');

test('Instance colours allow presets and six-digit RGB hex only', () => {
  assert.equal(normalizeInstanceColor(' Green '), 'green');
  assert.equal(normalizeInstanceColor(' #A1B2C3 '), '#a1b2c3');
  for (const value of ['#fff', '#12345678', '#zzzzzz', 'url(file:///tmp/image)', 'rgb(1,2,3)']) {
    assert.equal(normalizeInstanceColor(value), '');
  }
});

test('icons and tab snapshots accept only bounded image data from the Instance observer', () => {
  const inline = 'data:image/svg+xml;base64,' + Buffer.from('<svg/>').toString('base64');
  assert.equal(normalizeInstanceFavicon(inline), inline);
  assert.equal(normalizeInstanceFavicon('data:image/png;base64,' + Buffer.alloc(65537).toString('base64')), '');
  assert.equal(normalizeInstanceFavicon('data:text/html;base64,YQ=='), '');
  assert.equal(normalizeInstanceFavicon('https://example.com/icon.png'), '');
  assert.equal(normalizeInstanceIcon('language'), 'language');
  assert.equal(normalizeInstanceIcon('auto_awesome'), 'auto_awesome');
  assert.equal(normalizeInstanceIcon('favorite'), 'favorite');
  const tabs = new Map([['tab', { id: 'tab', icon: 'terminal', favicon: inline }]]);
  assert.equal(makeTabsSnapshot(tabs, 'tab').tabs[0].favicon, inline);
  assert.equal(makeTabsSnapshot(tabs, 'tab').tabs[0].icon, 'terminal');
});

test('local URLs allow only localhost-style HTTP URLs without credentials', () => {
  assert.equal(isAllowedLocalInstanceUrl('http://127.0.0.1:32080/'), true);
  assert.equal(isAllowedLocalInstanceUrl('http://localhost:8880/'), true);
  assert.equal(isAllowedLocalInstanceUrl('http://localhost:65535/'), true);
  assert.equal(isAllowedLocalInstanceUrl('http://localhost:0/'), false);
  assert.equal(isAllowedLocalInstanceUrl('http://localhost:65536/'), false);
  assert.equal(isAllowedLocalInstanceUrl('https://[::1]:8880/'), true);
  assert.equal(isAllowedLocalInstanceUrl('https://example.com/'), false);
  assert.equal(isAllowedLocalInstanceUrl('http://user:pass@127.0.0.1:32080/'), false);
  assert.equal(isAllowedLocalInstanceUrl('file:///tmp/index.html'), false);
});

test('remote URLs allow normal HTTP URLs without credentials', () => {
  assert.equal(isAllowedRemoteInstanceUrl('https://example.com/a0'), true);
  assert.equal(isAllowedRemoteInstanceUrl('http://agent-zero.example.test/'), true);
  assert.equal(isAllowedRemoteInstanceUrl('https://token@example.com/'), false);
  assert.equal(isAllowedRemoteInstanceUrl('ftp://example.com/'), false);
});

test('normalizeHttpUrl canonicalizes valid HTTP URLs and rejects invalid values', () => {
  assert.equal(normalizeHttpUrl(' http://127.0.0.1:32080 '), 'http://127.0.0.1:32080/');
  assert.equal(normalizeHttpUrl('not a url'), '');
  assert.equal(normalizeHttpUrl('file:///tmp/nope'), '');
});

test('instance section URL only appends known Agent Zero anchors', () => {
  assert.equal(
    instanceUiSectionUrl('http://127.0.0.1:32080/', 'self-update'),
    'http://127.0.0.1:32080/#section-self-update'
  );
  assert.equal(
    instanceUiSectionUrl('http://127.0.0.1:32080/#settings', 'self-update'),
    'http://127.0.0.1:32080/#section-self-update'
  );
  assert.equal(
    instanceUiSectionUrl('http://127.0.0.1:32080/', 'advanced'),
    'http://127.0.0.1:32080/'
  );
});

test('Self Update waits through the splash, focuses one modal and abandons a changed page', async () => {
  const script = new vm.Script(instanceUiSectionScript('self-update'));
  const location = { href: 'http://localhost/#section-self-update' };
  const calls = [];
  let next;
  let now = 0;
  const window = {
    location,
    setTimeout: callback => { next = callback; },
    history: { replaceState: (_, __, url) => calls.push(url) }
  };
  const page = { window, document: { readyState: 'complete' }, Date: { now: () => now } };
  const opening = script.runInNewContext(page);
  now = 15000;
  next();
  assert.deepEqual(calls, []);
  window.openModal = () => assert.fail('Use the existing modal when possible');
  window.ensureModalOpen = path => calls.push(path);
  next();
  assert.equal(await opening, true);
  assert.deepEqual(calls, ['settings/external/self-update-modal.html']);

  delete window.ensureModalOpen;
  delete window.openModal;
  const canceled = script.runInNewContext(page);
  location.href = 'http://localhost/#settings';
  next();
  assert.equal(await canceled, false);
  assert.equal(calls.length, 1);

  const fallback = script.runInNewContext(page);
  now += 20000;
  next();
  assert.equal(await fallback, false);
  assert.equal(calls.at(-1), '#section-self-update');
  assert.equal(instanceUiSectionScript('advanced'), '');
});

test('instance tab navigation stays on the Agent Zero origin', () => {
  const localTab = { kind: 'local', url: 'http://127.0.0.1:32080/' };
  const remoteTab = { kind: 'remote', url: 'https://agent-zero.example.com/' };

  assert.equal(isAllowedInstanceTabNavigationUrl(localTab, 'http://127.0.0.1:32080/#settings'), true);
  assert.equal(isAllowedInstanceTabNavigationUrl(localTab, 'http://127.0.0.1:32080/oauth/callback'), true);
  assert.equal(isAllowedInstanceTabNavigationUrl(remoteTab, 'https://agent-zero.example.com/chats'), true);
  assert.equal(isAllowedInstanceTabNavigationUrl(localTab, 'https://github.com/login/oauth/authorize?client_id=abc'), false);
  assert.equal(isAllowedInstanceTabNavigationUrl(localTab, 'https://agent-zero.trycloudflare.com/'), false);
  assert.equal(isAllowedInstanceTabNavigationUrl(localTab, 'https://token@example.com/'), false);
  assert.equal(isAllowedInstanceTabNavigationUrl(localTab, 'file:///tmp/nope'), false);
  assert.equal(isAllowedInstanceTabNavigationUrl(localTab, 'vscode://file/tmp/nope'), false);
});

test('makeTabKey uses stable identity before URL fallback', () => {
  assert.equal(
    makeTabKey({ kind: 'local', containerId: 'abc123', url: 'http://127.0.0.1:32080/' }),
    'local:abc123'
  );
  assert.equal(
    makeTabKey({ kind: 'remote', instanceId: 'remote-1', url: 'https://example.com/' }),
    'remote:remote-1'
  );
  assert.equal(
    makeTabKey({ kind: 'local', url: 'http://127.0.0.1:32080/' }),
    'local:http://127.0.0.1:32080/'
  );
});

test('web UI login request posts local credentials to same-origin login route', () => {
  const request = webUiLoginRequestForTarget(
    {
      kind: 'local',
      containerId: 'abc123',
      url: 'http://127.0.0.1:32080/plugins/tool?next=nope#section'
    },
    { username: ' jan ', password: 'secret pass' }
  );

  assert.equal(request.url, 'http://127.0.0.1:32080/login');
  assert.equal(request.body, 'username=jan&password=secret+pass&next=%2Fplugins%2Ftool%3Fnext%3Dnope');
});

test('web UI login request posts secure remote credentials to same-origin login route', () => {
  const request = webUiLoginRequestForTarget(
    {
      kind: 'remote',
      instanceId: 'remote-1',
      url: 'https://agent-zero.example.com/plugins/tool?next=nope#section'
    },
    { username: ' jan ', password: 'secret pass' }
  );

  assert.equal(request.url, 'https://agent-zero.example.com/login');
  assert.equal(request.body, 'username=jan&password=secret+pass&next=%2Fplugins%2Ftool%3Fnext%3Dnope');
});

test('web UI login request ignores unsafe remote or incomplete credential targets', () => {
  assert.equal(
    webUiLoginRequestForTarget(
      { kind: 'remote', instanceId: 'remote-1', url: 'http://agent-zero.example.test/' },
      { username: 'jan', password: 'secret' }
    ),
    null
  );
  assert.equal(
    webUiLoginRequestForTarget(
      { kind: 'local', containerId: 'abc123', url: 'http://127.0.0.1:32080/' },
      { username: 'jan', password: '' }
    ),
    null
  );
});

test('saved login accepts only same-origin redirects away from /login that switch the POST to GET', () => {
  const target = { kind: 'remote', instanceId: 'fixture', url: 'https://example.test/ui' };
  for (const code of [301, 302, 303]) {
    assert.equal(instanceLoginRedirectSucceeded(target, code, target.url), true);
  }
  for (const code of [200, 304, 307, 308, 503]) {
    assert.equal(instanceLoginRedirectSucceeded(target, code, target.url), false);
  }
  for (const destination of [
    'https://example.test/login?rejected=1', 'https://example.test:8443/ui',
    'https://other.example.test/', 'https://user@example.test/', 'http://example.test/', 'file:///tmp/'
  ]) assert.equal(instanceLoginRedirectSucceeded(target, 302, destination), false);
  assert.equal(instanceTabLoginRecoveryTarget(target, 'https://other.example.test/login'), null);
  assert.equal(instanceTabLoginRecoveryTarget(target, 'https://example.test/login-more'), null);
});

test('credentials are read only for eligible targets and rechecked against the saved origin', async () => {
  const target = { kind: 'remote', instanceId: 'fixture', url: 'https://example.test/ui' };
  const secret = { username: 'fixture', password: 'fixture' };
  let saved = { id: 'fixture', url: 'https://example.test/' };
  let reads = 0;
  const manager = {
    async getRemoteInstanceCredentials() { reads++; return secret; },
    async getRemoteInstance() { return saved; },
    async getLocalInstanceCredentials() { reads++; return secret; }
  };
  for (const value of [
    { ...target, url: 'http://example.test/' },
    { ...target, url: 'https://user:secret@example.test/' },
    { ...target, url: 'https://example.test:0/' },
    { ...target, instanceId: '' },
    { kind: 'local', containerId: 'abc123', url: 'https://example.test/' },
    { kind: 'local', containerId: 'not-a-container', url: 'http://127.0.0.1/' }
  ]) assert.equal(await resolveInstanceCredentials(value, manager), null);
  assert.equal(reads, 0);
  assert.deepEqual(await resolveInstanceCredentials(target, manager), secret);
  assert.deepEqual(await resolveInstanceCredentials({
    kind: 'local', containerId: 'abc123', url: 'http://127.0.0.1:32080/'
  }, manager), secret);

  let resume;
  manager.getRemoteInstanceCredentials = () => new Promise(resolve => { resume = resolve; });
  const pending = resolveInstanceCredentials(target, manager);
  saved = { ...saved, url: 'https://example.test:8443/' };
  resume(secret);
  await assert.rejects(pending, { code: 'INSTANCE_CHANGED' });

  manager.getRemoteInstanceCredentials = async () => secret;
  saved = { id: 'different', url: target.url };
  await assert.rejects(resolveInstanceCredentials(target, manager), { code: 'INSTANCE_CHANGED' });
  manager.getRemoteInstanceCredentials = async () => {
    throw Object.assign(new Error('Unavailable'), { code: 'CREDENTIALS_UNREADABLE' });
  };
  await assert.rejects(resolveInstanceCredentials(target, manager), { code: 'CREDENTIALS_UNREADABLE' });
});

test('instance tab login recovery returns to the previous same-origin page', () => {
  assert.equal(
    instanceTabLoginRecoveryTarget(
      { kind: 'local', containerId: 'abc123', url: 'http://127.0.0.1:32080/chats?tab=1#current' },
      'http://127.0.0.1:32080/login'
    ).url,
    'http://127.0.0.1:32080/chats?tab=1#current'
  );
  assert.equal(
    instanceTabLoginRecoveryTarget(
      { kind: 'local', containerId: 'abc123', url: 'http://127.0.0.1:32080/login' },
      'http://127.0.0.1:32080/login'
    ).url,
    'http://127.0.0.1:32080/'
  );
});

test('CLI credential handoff allows local loopback and secure remotes only', () => {
  assert.equal(
    cliCredentialsAllowedForTarget({
      kind: 'local',
      containerId: 'abc123',
      url: 'http://127.0.0.1:32080/'
    }),
    true
  );
  assert.equal(
    cliCredentialsAllowedForTarget({
      kind: 'remote',
      instanceId: 'remote-1',
      url: 'https://agent-zero.example.com/'
    }),
    true
  );
  assert.equal(
    cliCredentialsAllowedForTarget({
      kind: 'remote',
      instanceId: 'remote-1',
      url: 'http://agent-zero.example.test/'
    }),
    false
  );
  assert.equal(
    cliCredentialsAllowedForTarget({
      kind: 'remote',
      instanceId: 'remote-1',
      url: 'https://user:pass@agent-zero.example.com/'
    }),
    false
  );
});

test('makeTabsSnapshot exposes only sanitized tab fields', () => {
  const tabs = new Map();
  tabs.set('tab-1', {
    id: 'tab-1',
    key: 'local:abc:http://127.0.0.1:32080/',
    kind: 'local',
    title: 'Agent Zero',
    url: 'http://127.0.0.1:32080/',
    containerId: 'abc',
    color: ' ROSE ',
    icon: 'terminal',
    loading: false,
    canReload: true,
    view: { secret: true }
  });

  assert.deepEqual(makeTabsSnapshot(tabs, 'tab-1'), {
    tabs: [{
      id: 'tab-1',
      kind: 'local',
      title: 'Agent Zero',
      url: 'http://127.0.0.1:32080/',
      containerId: 'abc',
      instanceId: '',
      active: true,
      loading: false,
      canReload: true,
      color: 'rose',
      icon: 'terminal',
      hostAccess: { state: 'disconnected', connected: false }
    }],
    activeTabId: 'tab-1'
  });
});

test('makeTabsSnapshot supports launcher home with no active instance tab', () => {
  const tabs = new Map();
  tabs.set('tab-1', {
    id: 'tab-1',
    kind: 'local',
    title: 'Research instance',
    url: 'http://127.0.0.1:32080/',
    containerId: 'abc',
    loading: false,
    canReload: true
  });

  assert.deepEqual(makeTabsSnapshot(tabs, ''), {
    tabs: [{
      id: 'tab-1',
      kind: 'local',
      title: 'Research instance',
      url: 'http://127.0.0.1:32080/',
      containerId: 'abc',
      instanceId: '',
      active: false,
      loading: false,
      canReload: true,
      color: '',
      icon: '',
      hostAccess: { state: 'disconnected', connected: false }
    }],
    activeTabId: ''
  });
});

test('makeTabsSnapshot keeps a detached Host access lease available to Instance controls', () => {
  const tabs = new Map();
  tabs.set('tab-1', {
    id: 'tab-1',
    kind: 'local',
    title: 'Research instance',
    url: 'http://127.0.0.1:32080/',
    containerId: 'abc',
    detached: true,
    icon: 'not-an-icon',
    hostAccess: { state: 'connected', connected: true }
  });

  assert.deepEqual(makeTabsSnapshot(tabs, ''), {
    tabs: [{
      id: 'tab-1',
      kind: 'local',
      title: 'Research instance',
      url: 'http://127.0.0.1:32080/',
      containerId: 'abc',
      instanceId: '',
      active: false,
      loading: false,
      canReload: false,
      color: '',
      icon: '',
      detached: true,
      hostAccess: { state: 'connected', connected: true }
    }],
    activeTabId: ''
  });
});

test('reorderAttachedInstanceTabs applies exact attached order without moving detached slots', () => {
  const tabs = new Map([
    ['first', { id: 'first' }],
    ['detached', { id: 'detached', detached: true }],
    ['second', { id: 'second' }],
    ['third', { id: 'third' }]
  ]);

  const reordered = reorderAttachedInstanceTabs(tabs, ['third', 'first', 'second']);
  assert.deepEqual(Array.from(reordered.keys()), ['third', 'detached', 'first', 'second']);
  assert.equal(reorderAttachedInstanceTabs(tabs, ['first', 'first', 'third']), null);
  assert.equal(reorderAttachedInstanceTabs(tabs, ['first', 'missing', 'third']), null);
});

test('Instance F5 shortcut accepts only key down', () => {
  assert.equal(isInstanceTabReloadShortcut({ type: 'keyDown', key: 'F5' }), true);
  assert.equal(isInstanceTabReloadShortcut({ type: 'keyUp', key: 'F5' }), false);
  assert.equal(isInstanceTabReloadShortcut({ type: 'keyDown', key: 'r' }), false);
});

test('Instance zoom shortcuts support platform modifiers, plus, minus, numpad, and reset', () => {
  for (const platform of ['win32', 'linux', 'darwin']) {
    const modifier = platform === 'darwin' ? { meta: true } : { control: true };
    const input = (key, extra = {}) => ({ type: 'keyDown', key, ...modifier, ...extra });
    for (const key of ['+', '=']) assert.equal(instanceTabZoomDelta(input(key), platform), 0.5);
    assert.equal(instanceTabZoomDelta(input('+', { shift: true }), platform), 0.5);
    assert.equal(instanceTabZoomDelta(input('-'), platform), -0.5);
    assert.equal(instanceTabZoomDelta(input('Add', { code: 'NumpadAdd' }), platform), 0.5);
    assert.equal(instanceTabZoomDelta(input('Subtract', { code: 'NumpadSubtract' }), platform), -0.5);
    assert.equal(instanceTabZoomDelta(input('0'), platform), 0);
    for (const value of [
      input('+', { type: 'keyUp' }), input('+', { alt: true }), input('0', { shift: true }),
      input('+', { control: true, meta: true }), input('x'),
      input('+', { control: false, meta: false }),
      input('+', platform === 'darwin' ? { control: true, meta: false } : { control: false, meta: true })
    ]) assert.equal(instanceTabZoomDelta(value, platform), null);
  }
});

test('Rune routes zoom, F5, and tab selection only from a visible surface', () => {
  const makeTab = (id, options) => ({ id, browser: { isDestroyed: () => false }, ...options });
  const active = makeTab('active');
  const detached = makeTab('detached', { detached: true });
  const tabs = new Map([active, makeTab('other'), detached].map(tab => [tab.id, tab]));
  const action = (surface, key, bounds = { x: 0, y: 47 }, current = active.id) =>
    instanceShortcutAction(surface, { key, control: key !== 'F5', type: 'keyDown' }, tabs, current, bounds, 'linux');
  for (const surface of ['main', active.id]) {
    assert.deepEqual(action(surface, '+'), { type: 'zoom', tab: active, delta: 0.5 });
    assert.deepEqual(action(surface, 'F5'), { type: 'reload', tab: active });
    assert.deepEqual(action(surface, 'Tab'), { type: 'select', id: 'other' });
    assert.deepEqual(action(surface, '1'), { type: 'select', id: '' });
    assert.equal(action(surface, '+', null), null);
    assert.equal(action(surface, 'Tab', null), null);
  }
  assert.deepEqual(action('main', 'Tab', null, ''), { type: 'select', id: 'active' });
  assert.equal(action('main', '+', null, ''), null);
  assert.equal(action('other', '+'), null);
  assert.equal(action('tag-1', '+'), null);
  assert.deepEqual(action(detached.id, '0'), { type: 'zoom', tab: detached, delta: 0 });
  assert.deepEqual(action(detached.id, 'F5'), { type: 'reload', tab: detached });
  assert.equal(action(detached.id, 'Tab'), null);
  detached.detachedContentVisible = false;
  assert.equal(action(detached.id, 'F5'), null);
  active.loading = true;
  assert.equal(action('main', 'F5'), null);
  active.canReload = true;
  assert.deepEqual(action('main', 'F5'), { type: 'reload', tab: active });
  active.browser.isDestroyed = () => true;
  assert.equal(action('main', '+'), null);
});

test('tab shortcuts follow visible order, wrap, and respect platform modifiers', () => {
  const tabs = new Map([
    ['first', { id: 'first' }],
    ['detached', { id: 'detached', detached: true }],
    ['second', { id: 'second' }]
  ]);
  const key = (key, modifiers = {}) => ({ type: 'keyDown', key, ...modifiers });
  for (const platform of ['linux', 'win32', 'darwin']) {
    const modifier = platform === 'darwin' ? { meta: true } : { control: true };
    const target = (input, active = '') => instanceTabShortcutTarget(input, tabs, active, platform);
    assert.equal(target(key('1', modifier), 'second'), '');
    assert.equal(target(key('2', modifier)), 'first');
    assert.equal(target(key('3', modifier)), 'second');
    assert.equal(target(key('9', modifier)), null);
    assert.equal(target(key('&', { ...modifier, code: 'Digit1' })), '');
    assert.equal(target(key('Tab', { control: true })), 'first');
    assert.equal(target(key('Tab', { control: true }), 'second'), '');
    assert.equal(target(key('Tab', { control: true, shift: true })), 'second');
    assert.equal(target(key('Tab', { control: true, shift: true }), 'second'), 'first');
    for (const input of [
      key('2'), key('2', { ...modifier, alt: true }),
      key('2', { ...modifier, shift: true }), key('2', { control: true, meta: true }),
      key('2', platform === 'darwin' ? { control: true } : { meta: true }),
      key('Tab', { meta: true }), { ...key('2', modifier), type: 'keyUp' }
    ]) assert.equal(target(input), null);
  }
  const reordered = reorderAttachedInstanceTabs(tabs, ['second', 'first']);
  assert.equal(instanceTabShortcutTarget(key('2', { control: true }), reordered, '', 'linux'), 'second');
  assert.equal(instanceTabShortcutTarget(key('Tab', { control: true }), new Map(), '', 'linux'), null);
  const many = new Map(Array.from({ length: 10 }, (_, i) => [`tab-${i}`, { id: `tab-${i}` }]));
  assert.equal(instanceTabShortcutTarget(key('9', { control: true }), many, '', 'linux'), 'tab-7');
});

// Boot the actual worker in a fixture realm. No live Docker, network,
// credential store, CLI, profile or desktop services are available here.
function workerFixture(manager, gateway) {
  const handlers = new Map();
  const stubs = {
    './native': {
      handle: (name, handler) => handlers.set(name, handler),
      on() {}, start() {}, post() {}, publish() {}, request: async () => true
    },
    './host_gateway': {
      ...require('./host_gateway'),
      HostGatewaySupervisor: class { constructor() { return gateway; } }
    },
    './docker_manager': { events: new EventEmitter(), isSemverReleaseTag: () => false, ...manager },
    './platform': { getUserDataPath: () => '/fixture' },
    './content': { resolveContent: async () => ({ root: '/fixture' }) },
    './instance_tabs': require('./instance_tabs'),
    './host_access': require('./host_access'),
    './a0_tag': require('./a0_tag'),
    '../../package.json': { version: 'fixture' },
    'node:console': require('node:console'),
    'node:path': path,
    'node:os': { homedir: () => '/fixture', hostname: () => 'fixture' }
  };
  const worker = vm.createContext({
    __dirname, global: {}, URL, Map, console,
    process: {
      env: { A0_LAUNCHER_SMOKE: '1', A0_LAUNCHER_GITHUB_REPO: 'test/test' },
      cwd: () => '/fixture', argv: [], stderr: process.stderr
    },
    require: name => stubs[name] || {}
  });
  vm.runInContext(fs.readFileSync(require.resolve('./main'), 'utf8'), worker);
  return { handlers, worker, tabs: vm.runInContext('instanceTabs', worker) };
}

test('Docker Desktop setup uses the native Windows CPU, including an emulated worker', () => {
  const { worker } = workerFixture({}, {});
  const { process: host } = worker;
  host.platform = 'win32';
  const installer = () => new URL(worker.getDockerDesktopInstallerConfig().url).pathname;
  host.arch = 'x64';
  assert.match(installer(), /^\/win\/main\/amd64\//);
  host.env.PROCESSOR_ARCHITEW6432 = 'ARM64';
  assert.match(installer(), /^\/win\/main\/arm64\//);
  delete host.env.PROCESSOR_ARCHITEW6432;
  host.arch = 'arm64';
  assert.match(installer(), /^\/win\/main\/arm64\//);
});

test('shortcut eligibility follows the active view, detachment, and modal visibility', async () => {
  const { worker, handlers, tabs } = workerFixture({}, {});
  const limits = new Map();
  for (const id of ['one', 'two']) {
    tabs.set(id, {
      id, canReload: true,
      browser: { setShortcutLimit: limit => limits.set(id, limit) }
    });
  }
  worker.setActiveInstanceTab('one');
  assert.deepEqual([...limits.values()], [0, 0]);
  const setBounds = handlers.get('docker-manager:setInstanceTabBounds');
  await setBounds({}, { x: 0, y: 47, width: 640, height: 480 });
  assert.deepEqual([...limits.values()], [3, 0]);
  await worker.detachInstanceTab('two');
  assert.deepEqual([...limits.values()], [2, 1]);
  await setBounds({}, {});
  assert.deepEqual([...limits.values()], [0, 1]);
  await handlers.get('docker-manager:setDetachedInstanceContentVisible')({ surface: 'two' }, { id: 'two', visible: false });
  assert.deepEqual([...limits.values()], [0, 0]);
  await worker.reattachInstanceTab('two');
  await setBounds({}, { x: 0, y: 47, width: 640, height: 480 });
  assert.deepEqual([...limits.values()], [0, 3]);
  worker.selectInstanceHome();
  assert.deepEqual([...limits.values()], [0, 0]);
});

test('Linux A0 Tag gives the user a way to show the leased page before asking for its microphone', async () => {
  const { worker } = workerFixture({}, {});
  worker.process.platform = 'linux';
  const tab = { id: 'voice', browser: { isDestroyed: () => false } };
  worker.resolveA0TagLease = () => ({ ready: true, tab });
  const hidden = { code: 'A0_TAG_MICROPHONE_TAB_HIDDEN' };
  await assert.rejects(worker.a0TagMicrophoneStatus('voice'), hidden);
  await assert.rejects(worker.transcribeA0TagMicrophone('voice'), hidden);
  tab.detached = true;
  assert.equal(worker.a0TagVoiceLease('voice').tab, tab);
  tab.detachedContentVisible = false;
  assert.throws(() => worker.a0TagVoiceLease('voice'), hidden);
});

test('remote URL edits close attached and detached surfaces and their gateway leases after saving', async () => {
  let remote = { id: 'remote-1', name: 'Test', url: 'https://old.example.com/' };
  const closed = [];
  const stopped = [];
  const { handlers, tabs } = workerFixture({
    getRemoteInstance: async () => remote,
    updateRemoteInstance: async (_id, patch) => {
      if (patch.url === 'invalid') throw new Error('Invalid URL');
      remote = { ...remote, ...patch };
      return remote;
    },
    toErrorResponse: error => ({ error: error.message })
  }, { stop: id => stopped.push(id) });
  for (const id of ['attached', 'detached', 'other']) {
    tabs.set(id, {
      id, kind: 'remote', instanceId: id === 'other' ? 'remote-2' : remote.id,
      detached: id === 'detached', browser: { close: () => closed.push(id) }
    });
  }
  const update = patch => handlers.get('docker-manager:updateRemoteInstance')({}, { id: remote.id, ...patch });
  assert.equal((await update({ name: 'Renamed' })).name, 'Renamed');
  assert.equal((await update({ url: 'invalid' })).error, 'Invalid URL');
  assert.equal(tabs.size, 3);
  const saved = await update({ url: 'https://new.example.com/' });
  assert.equal(saved.url, 'https://new.example.com/');
  assert.deepEqual([...tabs.keys()], ['other']);
  assert.deepEqual(stopped, ['remote:remote-1', 'remote:remote-1']);
  assert.deepEqual(closed, ['attached', 'detached']);
});

test('a gateway cannot start after its tab closes while credentials are loading', async () => {
  const tab = { id: 'tab', kind: 'remote', instanceId: 'remote-1', url: 'https://example.test/' };
  let starts = 0;
  let reads = 0;
  const { worker, tabs } = workerFixture({
    getHostAccessSettings: async () => ({ instances: { 'remote:remote-1': { configured: true, masterEnabled: true } } }),
    getRemoteInstanceCredentials: async () => { reads++; tabs.delete(tab.id); return {}; },
    getRemoteInstance: async () => ({ id: tab.instanceId, url: tab.url })
  }, { start: () => { starts++; } });
  tabs.set(tab.id, tab);
  Object.assign(worker, {
    resolveTabHostWorkspace: async () => ({ path: '/test-workspace' }),
    ensureA0CliInstalled: async () => {},
    findA0CliBinary: () => '/test-cli',
    gatewayHostForTab: () => tab.url,
    coreSupportsLauncherGateway: async () => true
  });
  assert.equal(await worker.startHostGatewayForTab(tab), null);
  assert.equal(reads, 1);
  assert.equal(starts, 0);
});

test('saving Host access off invalidates an older startup still awaiting credentials', async () => {
  const tab = { id: 'tab', kind: 'remote', instanceId: 'remote-1', url: 'https://example.test/' };
  let configured = true;
  let starts = 0;
  let ready;
  let release;
  const reading = new Promise(resolve => { ready = resolve; });
  const credentials = new Promise(resolve => { release = resolve; });
  const { worker, tabs } = workerFixture({
    getHostAccessSettings: async () => ({ instances: { 'remote:remote-1': { configured } } })
  }, {
    start: () => { starts++; },
    stop() {}, isSuppressed: () => false
  });
  tabs.set(tab.id, tab);
  Object.assign(worker, {
    resolveTabHostWorkspace: async () => ({ path: '/test-workspace' }),
    ensureA0CliInstalled: async () => {},
    findA0CliBinary: async () => '/test-cli',
    coreSupportsLauncherGateway: async () => true,
    instanceCredentialsForCliTarget: () => { ready(); return credentials; }
  });
  const original = worker.startHostGatewayForTab(tab);
  await reading;
  configured = false;
  await worker.restartHostGatewayForTab(tab);
  release({});
  assert.equal(await original, null);
  assert.equal(starts, 0);
  assert.equal(tab.hostAccess.state, 'disconnected');
  assert.equal(tab.hostAccessConfig.configured, false);
});

test('Disconnect while preparing a gateway stays in effect until explicit Reconnect', async () => {
  const tab = {
    id: 'tab', kind: 'remote', instanceId: 'remote-1', url: 'https://example.test/',
    hostAccess: { state: 'connecting' }
  };
  const starts = [];
  const { worker, tabs } = workerFixture({
    getHostAccessSettings: async () => ({ instances: { 'remote:remote-1': { configured: true } } })
  }, {
    start: key => { starts.push(key); return { state: 'connected' }; },
    stop() {}, disconnect: () => false, isSuppressed: () => false,
    statusFor: () => ({ state: 'disconnected' })
  });
  tabs.set(tab.id, tab);
  Object.assign(worker, {
    resolveTabHostWorkspace: async () => ({ path: '/test-workspace' }),
    ensureA0CliInstalled: async () => {},
    findA0CliBinary: async () => '/test-cli',
    coreSupportsLauncherGateway: async () => true,
    instanceCredentialsForCliTarget: async () => null
  });
  const pending = worker.startHostGatewayForTab(tab);
  assert.equal(worker.disconnectHostGatewayForTab(tab).suppressed, true);
  assert.equal(await pending, null);
  assert.equal((await worker.restartHostGatewayForTab(tab)).suppressed, true);
  assert.deepEqual(starts, []);
  assert.equal((await worker.reconnectHostGatewayForTab(tab)).state, 'connected');
  assert.deepEqual(starts, ['remote:remote-1']);
});

test('CLI maintenance resumes only live eligible tabs, including starts deferred during handoff', async () => {
  const resumed = [];
  const { worker, tabs } = workerFixture({}, {
    statusFor: key => ({
      connected: key !== 'remote:failed', retryable: key === 'remote:failed',
      suppressed: key === 'remote:disconnected'
    }),
    isSuppressed: key => key === 'remote:disconnected',
    stopAll: (reason, options) => {
      assert.equal(reason, 'cli_update');
      assert.equal(options.preserveSuppression, true);
    },
    waitForStopped: async () => {}
  });
  worker.restartHostGatewayForTab = tab => resumed.push(tab.id);
  for (const id of ['active', 'closed', 'failed', 'disconnected']) {
    tabs.set(id, { id, kind: 'remote', instanceId: id, a0TagLeaseVersion: 1 });
  }
  const resume = await worker.pauseHostGatewaysForCli();
  assert.equal(tabs.get('active').a0TagLeaseVersion, 2);
  tabs.delete('closed');
  const late = { id: 'late', kind: 'remote', instanceId: 'late' };
  tabs.set(late.id, late);
  await worker.startHostGatewayForTab(late);
  assert.deepEqual(resumed, []);
  resume();
  resume();
  assert.deepEqual(resumed, ['active', 'late']);
});

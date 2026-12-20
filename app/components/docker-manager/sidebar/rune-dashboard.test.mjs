import assert from 'node:assert/strict';
import { test } from 'node:test';
import { dashboardSnapshot, runDashboardAction } from './rune-dashboard.js';

test('Rune receives counts, health and bounded labels without Instance or update details', () => {
  const state = {
    stateLoaded: true,
    runtime: { state: 'ready' },
    containers: [{ state: 'running', name: 'private' }, { state: 'exited' }],
    remoteInstances: [
      { url: 'https://private.invalid', health: { status: 'online' } },
      { health: { status: 'offline' } },
      { health: null }
    ],
    meta: { launcherUpdate: { state: 'downloading', progress: 1.5, button: 'private', path: 'private' } },
    instanceTabs: { tabs: [{ id: 'private', active: true, detached: true }] }
  };
  assert.deepEqual(dashboardSnapshot(state, 'settings', false), {
    section: 'settings', active: false, blocked: false,
    loading: false, loaded: true, failed: false, available: true,
    local: 2, running: 1, remote: 3, online: 1, checking: true,
    update: 'downloading', percent: 100, install: 'Install update'
  });
  state.instanceTabs.tabs[0].detached = false;
  state.meta.launcherUpdate = { state: 'downloaded', button: 'Open disk image' };
  const attached = dashboardSnapshot(state, 'private', true);
  assert.equal(attached.active, true);
  assert.equal(attached.blocked, true);
  assert.equal(attached.section, 'sessions');
  assert.equal(attached.install, 'Open disk image');
});

test('Rune uses named actions and rechecks the current surface and update stage on every click', () => {
  const calls = [];
  const record = value => calls.push(value);
  const actions = {
    openResourceLink: record,
    refresh: () => record('refresh'),
    checkLauncherUpdate: () => record('check'),
    downloadLauncherUpdate: () => record('download'),
    installLauncherUpdate: () => record('install')
  };
  const send = (command, change = {}) => runDashboardAction(command,
    { update: 'downloaded', ...change }, actions, record);
  for (const blocked of [{ active: true }, { blocked: true }, { update: 'installing' }]) {
    for (const command of ['versions', 'refresh', 'support', 'install']) send(command, blocked);
  }
  send('unknown');
  send('https://private.invalid');
  send('refresh', { loading: true });
  send('download'); // Now downloaded. A stale press must never install it.
  send('install', { update: 'update-available' });
  send('check', { update: 'checking' });
  assert.deepEqual(calls, []);
  send('settings');
  send('apiDashboard');
  send('refresh');
  send('check', { update: 'error' });
  send('download', { update: 'update-available' });
  send('install');
  assert.deepEqual(calls, ['settings', 'apiDashboard', 'refresh', 'check', 'download', 'install']);
});

test('Instance tools only open enabled dialogs from an unblocked Instances page', () => {
  const requests = [];
  const send = (action, changes = {}) => runDashboardAction(action, {
    section: 'sessions', tools: { create: true, connect: true, runtime: null }, ...changes
  }, {}, () => {}, value => requests.push(value));
  send('runtime');
  send('create', { section: 'versions' });
  send('connect', { active: true });
  send('create', { tools: { create: false } });
  send('connect', { blocked: true });
  send('connect', { update: 'installing' });
  send('create');
  send('connect');
  send('runtime', { tools: { runtime: true } });
  assert.deepEqual(requests, ['create', 'connect', 'runtime']);
});

'use strict';

const assert = require('node:assert/strict');
const { EventEmitter } = require('node:events');
const fs = require('node:fs');
const { PassThrough } = require('node:stream');
const test = require('node:test');
const { setImmediate: flush } = require('node:timers/promises');
const vm = require('node:vm');

const launcherFeed = 'https://api.github.com/repos/Publisher/launcher/releases/latest';
const cliFeed = 'https://api.github.com/repos/agent0ai/a0-connector/releases/latest';

// Exercise ordinary startup, including the private JSONL protocol. Only the
// test loader can read source. The worker has no real filesystem, processes,
// environment, network, Docker daemon or native host.
async function launch(t, {
  packaged = false, offline = false, platform = 'linux', ppid = 123, previousPid,
  argv = [], files = new Map(), expectedActions = []
} = {}) {
  const lookups = [];
  const messages = [];
  const requests = [];
  const commands = [];
  const spawns = [];
  const proc = Object.assign(new EventEmitter(), {
    stdin: new PassThrough(), stdout: new PassThrough(), stderr: new PassThrough(),
    argv, platform, ppid, cwd: () => '/dev-repo', exit: code => { proc.exitCode = code; },
    env: {
      RUNE_RELAUNCH_AFTER: previousPid,
      A0_LAUNCHER_PACKAGED: packaged ? '1' : '0',
      A0_LAUNCHER_SMOKE: '0',
      A0_LAUNCHER_DATA_DIR: '/profile',
      A0_LAUNCHER_LOCAL_REPO: '/dev-repo',
      A0_LAUNCHER_GITHUB_REPO: 'Development/launcher'
    }
  });
  proc.stdout.on('data', line => messages.push(JSON.parse(line)));
  const send = message => proc.stdin.write(JSON.stringify(message) + '\n');
  const tag = { enabled: true, instanceKey: 'remote:example', defaultProfile: 'test' };
  let finishDiscovery;
  const missing = async () => { throw new Error('No saved profile'); };
  const modules = {
    '../../package.json': { version: '1.11' },
    './instance_browser': {
      InstanceBrowser: class extends EventEmitter {
        open() {}
        close() {}
        isDestroyed() { return false; }
      }
    },
    './docker_manager': {
      events: new EventEmitter(),
      toErrorResponse: require('./docker_manager/errors').toErrorResponse,
      getRemoteInstance(id) {
        lookups.push(id);
        return { id, url: 'https://example.test/' };
      },
      getA0TagSettings: async () => tag,
      getDockerManagerState: async () => ({ a0Tag: tag, onboarding: 'new' })
    },
    'node:os': { homedir: () => '/home', hostname: () => 'test-host' },
    'node:path': require('node:path').posix,
    'node:fs/promises': {
      lstat: missing,
      readFile: async name => files.has(name) ? files.get(name) : missing(),
      unlink: async name => files.delete(name) || missing()
    },
    'node:fs': {
      writeFileSync: (name, data) => files.set(name, data),
      existsSync: name => ['/dev-repo/app/index.html', '/dev-repo/package.json', '/bin/a0'].includes(name),
      readFileSync(name) {
        if (name !== '/bundled/tests/reference/build-info.json') throw new Error('Missing file');
        return JSON.stringify({ githubRepo: 'Publisher/launcher' });
      }
    },
    'node:child_process': {
      execFile(command, args, options, reply) {
        commands.push([command, ...args]);
        if (command === 'sh') finishDiscovery = () => reply(null, '/bin/a0');
        else reply(null, args[0] === 'gateway' ? '--gateway-id --scopes file_read file_write' : 'v2.6');
        return {};
      },
      spawn(command) {
        spawns.push(command);
        throw new Error('Unexpected spawn');
      }
    }
  };
  const context = vm.createContext({
    __dirname: '/bundled/tests/reference', process: proc, URL, Buffer, AbortController, AbortSignal, setTimeout, clearTimeout,
    async fetch(url) {
      requests.push(url);
      if (url === cliFeed) return Response.json({ tag_name: 'v2.6' });
      if (offline || url !== launcherFeed) throw new Error('Offline');
      return Response.json({ tag_name: 'v1.12', draft: false, prerelease: false, assets: [] });
    }
  });
  context.global = context;
  function load(name) {
    if (Object.hasOwn(modules, name)) return modules[name];
    if (['node:console', 'node:events', 'node:readline', 'node:crypto', 'semver'].includes(name)) return require(name);
    assert.match(name, /^\.\/[a-z0-9_]+$/);
    const filename = require.resolve(name);
    const source = fs.readFileSync(filename, 'utf8');
    const mod = { exports: {} };
    vm.compileFunction(source, ['require', 'module'], { filename, parsingContext: context })(load, mod);
    modules[name] = mod.exports;
    return mod.exports;
  }
  load('./main');
  await flush();
  t.after(async () => {
    proc.stdin.end();
    await flush();
    assert.equal(proc.exitCode, 0);
    assert.deepEqual(spawns, []);
    const actions = messages.filter(m => m.type === 'native').map(m => m.action);
    assert.deepEqual(actions.filter(action => !['startup.open', 'startup.update'].includes(action)), expectedActions);
    assert.equal(actions.filter(action => action === 'startup.open').length, 1);
  });
  let sequence = 0;
  return {
    messages, requests, commands, finishDiscovery, lookups,
    async invoke(surface, action, payload) {
      const id = ++sequence;
      send({ type: 'invoke', id, surface, action, payload });
      await flush();
      return messages.find(m => m.type === 'reply' && m.id === id);
    },
    async open(root) {
      const open = messages.find(m => m.action === 'startup.open');
      assert.equal(open?.payload.root, root);
      send({ type: 'result', id: open.id, payload: true });
      await flush();
    }
  };
}

test('development opens before CLI discovery and publishes its eventual status without starting a gateway', async t => {
  const worker = await launch(t);
  await worker.open('/dev-repo/app');
  assert.equal((await worker.invoke('main', 'get-content-version')).payload, 'dev-local');
  const state = (await worker.invoke('main', 'docker-manager:getState')).payload;
  assert.equal(state.cli.installing, true);
  assert.equal(state.a0Tag.status, 'waiting_for_instance');
  worker.finishDiscovery();
  await flush();
  const latest = worker.messages.findLast(m => m.action === 'docker-manager:state');
  assert.deepEqual(latest.payload.cli, { installed: true, installing: false, command: 'a0' });
  assert.deepEqual(worker.requests, [cliFeed]);
  assert.deepEqual(worker.commands.slice(1), [['/bin/a0', 'gateway', '--help'], ['/bin/a0', '--version']]);
});

test('packaged startup waits for Continue and uses only its own publisher and bundled interface', async t => {
  const worker = await launch(t, { packaged: true });
  assert.deepEqual(worker.requests, [launcherFeed]);
  assert.equal(worker.messages.some(m => m.action === 'startup.open'), false);
  const update = worker.messages.findLast(m => m.action === 'startup.update').payload;
  assert.equal(update.state, 'update-available');
  assert.equal(update.readyToContinue, true);
  assert.match((await worker.invoke('main', 'docker-manager:getState')).error, /unavailable/);
  const pending = worker.invoke('startup', 'continue-after-launcher-update');
  await worker.open('/bundled/app');
  assert.equal((await pending).payload.ok, true);
  assert.match((await worker.invoke('startup', 'download-launcher-update')).error, /unavailable/);
  assert.equal((await worker.invoke('main', 'get-content-version')).payload, 'v1.11');
  assert.deepEqual((await worker.invoke('main', 'get-launcher-update-status')).payload, update);
  assert.match((await worker.invoke('instance-tab-1', 'get-launcher-update-status')).error, /unavailable/);
  assert.deepEqual(worker.requests, [launcherFeed]);
});

test('a failed packaged release lookup still opens the bundled interface', async t => {
  const worker = await launch(t, { packaged: true, offline: true });
  await worker.open('/bundled/app');
  assert.deepEqual(worker.requests, [launcherFeed]);
  assert.equal((await worker.invoke('main', 'get-app-version')).payload, '1.11');
});

const resumeFile = '/profile/resume-computer-use.json';

test('Computer Use restart requires saved changes and resumes only once under the matching Rune host', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const files = new Map();
  const worker = await launch(t, {
    platform: 'darwin', ppid: 987, files,
    expectedActions: ['instance.layout', 'project.dirty', 'project.dirty', 'app.restart']
  });
  await worker.open('/dev-repo/app');
  const opened = await worker.invoke('main', 'docker-manager:openInstanceUi', { kind: 'remote', instanceId: 'example' });
  assert.ok(opened.payload?.tabId, JSON.stringify(opened));
  const command = { tabId: opened.payload.tabId, action: 'restart_computer_use' };
  await worker.invoke('main', 'developer-project-dirty', true);
  const blocked = await worker.invoke('main', 'docker-manager:hostGatewayCommand', command);
  assert.equal(blocked.payload.code, 'UNSAVED_CHANGES');
  assert.equal(files.size, 0);
  await worker.invoke('main', 'developer-project-dirty', false);
  const restart = await worker.invoke('main', 'docker-manager:hostGatewayCommand', command);
  assert.equal(restart.payload.restarting, true);
  assert.equal(JSON.parse(files.get(resumeFile)).hostPid, 987);

  const relaunch = { platform: 'darwin', previousPid: '987', files, argv: ['--a0-resume-computer-use=remote:old'] };
  const next = await launch(t, { ...relaunch, expectedActions: ['instance.layout'] });
  await next.open('/dev-repo/app');
  t.mock.timers.tick(1500);
  await flush();
  assert.deepEqual(next.lookups, ['example']);
  assert.equal(files.size, 0);
  const again = await launch(t, relaunch);
  await again.open('/dev-repo/app');
  t.mock.timers.tick(1500);
  await flush();
  assert.deepEqual(again.lookups, []);
});

test('ordinary launches and invalid Computer Use handoffs never reopen an Instance', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const record = { kind: 'remote', id: 'example', hostPid: 987, time: Date.now() };
  for (const [previousPid, changes] of [
    [undefined, {}], ['986', {}], ['0', { hostPid: 0 }], ['-1', { hostPid: -1 }],
    ['987', { time: record.time - 120_000 }], ['987', { time: record.time + 120_000 }],
    ['987', { id: 'bad/id' }]
  ]) {
    const files = new Map([[resumeFile, JSON.stringify({ ...record, ...changes })]]);
    const worker = await launch(t, { platform: 'darwin', previousPid, files });
    await worker.open('/dev-repo/app');
    t.mock.timers.tick(1500);
    await flush();
    assert.deepEqual(worker.lookups, []);
    assert.equal(files.size, 0);
  }
});

'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const native = require('./native');
const { createUpdater } = require('./launcher_updater');

const repo = 'Example/a0-launcher';
const api = `https://api.github.com/repos/${repo}/releases`;
const payload = Buffer.from('synthetic release bytes');
const sha256 = createHash('sha256').update(payload).digest('hex');

async function fixture(t, {
  packaged = true, tag = 'v1.11', mode = 'macos-zip', action = 'restart',
  source = payload, redirect = 'https://release-assets.githubusercontent.com/assets/release',
  releaseOverrides = {}, open = true, arch = process.arch
} = {}) {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'launcher-update-'));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const profile = path.join(root, 'profile');
  const suffix = {
    'macos-zip': `macos-${arch}-update.zip`,
    'macos-dmg': `macos-${arch}.dmg`,
    'windows-installer': `windows-${arch}.exe`,
    'linux-appimage': `linux-${arch}.AppImage`,
    'linux-manual': `linux-${arch}.AppImage`
  }[mode];
  const name = `a0-launcher-${tag.slice(1)}-${suffix}`;
  const url = `https://github.com/${repo}/releases/download/${tag}/${name}`;
  const release = {
    tag_name: tag, draft: false, prerelease: false, ...releaseOverrides,
    assets: [{ name, state: 'uploaded', digest: 'sha256:' + sha256, size: payload.length, browser_download_url: url }]
  };
  const requests = [];
  const events = [];
  const calls = [];
  const control = { accepted: false, open };
  const dir = mode === 'windows-installer' ? profile + '-rune-updates' : path.join(profile, 'launcher-updates');
  const target = path.join(dir, name);

  t.mock.method(globalThis, 'fetch', async (request, options) => {
    requests.push(request);
    assert.ok(options.signal instanceof AbortSignal);
    if (request.startsWith(api + '/')) {
      assert.equal(options.redirect, 'error');
      return Response.json(release);
    }
    assert.equal(options.redirect, 'manual');
    if (request === url) return Response.redirect(redirect, 302);
    if (request === redirect) return new Response(source);
    throw new Error('Unexpected URL');
  });
  t.mock.method(native, 'request', async (name, data) => {
    calls.push(name);
    if (name === 'updateCapabilities') return { mode, arch };
    if (name === 'confirmUpdate') {
      assert.equal(data.repo, repo);
      assert.equal(data.version, tag);
      assert.ok(data.button);
      return control.accepted;
    }
    if (name === 'applyUpdate') {
      assert.equal(data.path, target);
      assert.equal(data.sha256, sha256);
      assert.equal(data.mode, mode);
      if (action === 'reject') throw new Error('Native verification failed');
      return { action };
    }
    if (name === 'openPath') {
      assert.equal(data.path, action === 'show' ? dir : target);
      return control.open;
    }
    throw new Error('Unexpected native action');
  });
  t.mock.method(native, 'post', name => calls.push(name));
  const updater = createUpdater({
    repo, packaged, userDataPath: profile, version: '1.10.0',
    publish: event => events.push(event),
    canInstall: () => !control.unsaved,
    async beforeInstall() {
      calls.push('beforeInstall');
      if (control.editDuringInstall) control.unsaved = true;
      return () => calls.push('resume');
    }
  });
  return { updater, control, requests, events, calls, url, dir, target };
}

test('startup only checks. Download, consent and installation are separate actions', async t => {
  const { updater, control, events, requests, calls, target } = await fixture(t);
  assert.equal((await updater.check()).status, 'update-available');
  assert.deepEqual(requests, [api + '/latest']);
  assert.equal((await updater.install()).ok, false);
  assert.deepEqual(calls, []);
  const download = updater.download();
  assert.equal((await updater.download()).status, 'busy');
  assert.equal((await download).status, 'downloaded');
  assert.deepEqual(await fs.readFile(target), payload);
  assert.equal(events.at(-1).progress, 1);
  assert.deepEqual(calls, ['updateCapabilities']);
  assert.equal((await updater.install()).status, 'downloaded');
  assert.deepEqual(calls, ['updateCapabilities', 'confirmUpdate']);
  control.accepted = true;
  assert.equal((await updater.install()).status, 'installing');
  assert.deepEqual(calls.slice(2), ['confirmUpdate', 'beforeInstall', 'applyUpdate', 'app.restart']);
});

test('unsaved project changes keep the download ready and prevent installer handoff', async t => {
  const { updater, control, calls } = await fixture(t);
  await updater.check();
  await updater.download();
  control.accepted = control.unsaved = true;
  assert.equal((await updater.install()).blocked, true);
  assert.deepEqual(calls, ['updateCapabilities']);
  control.unsaved = false;
  control.editDuringInstall = true;
  assert.equal((await updater.install()).blocked, true);
  assert.deepEqual(calls.slice(1), ['confirmUpdate', 'beforeInstall', 'resume']);
  control.unsaved = control.editDuringInstall = false;
  assert.equal((await updater.install()).status, 'installing');
  assert.deepEqual(calls.slice(-2), ['applyUpdate', 'app.restart']);
});

test('debug reinstall is package-only and pins an explicitly requested older tag', async t => {
  const { updater, requests, calls } = await fixture(t, { tag: 'v1.9' });
  assert.equal((await updater.check()).status, 'up-to-date');
  assert.equal((await updater.debugReinstall('../v1.9')).ok, false);
  assert.equal((await updater.debugReinstall('1.9.0')).status, 'downloaded');
  assert.equal(requests[1], api + '/tags/v1.9');
  assert.deepEqual(calls, ['updateCapabilities']);
});

test('reinstall without a tag uses the running version and waits for confirmation', async t => {
  const { updater, requests, calls } = await fixture(t, { tag: 'v1.10' });
  assert.equal((await updater.debugReinstall()).status, 'downloaded');
  assert.equal(requests[0], api + '/tags/v1.10');
  assert.deepEqual(calls, ['updateCapabilities']);
});

test('a cancelled quit resumes paused gateways once after handoff', async t => {
  const { updater, control, calls, events } = await fixture(t);
  await updater.debugReinstall('v1.11');
  control.accepted = true;
  assert.equal((await updater.install()).status, 'installing');
  await updater.quitCancelled();
  await updater.quitCancelled();
  assert.deepEqual(calls.slice(-2), ['app.restart', 'resume']);
  assert.equal(events.at(-1).state, 'error');
  assert.match(events.at(-1).message, /cancelled/);
});

test('development builds never contact the updater', async t => {
  const { updater, requests } = await fixture(t, { packaged: false });
  assert.equal((await updater.check()).status, 'disabled');
  assert.equal((await updater.debugReinstall('v1.9')).status, 'disabled');
  assert.deepEqual(requests, []);
});

test('a fork with only a test release does not interrupt startup', async t => {
  const { updater, requests } = await fixture(t, { tag: 'v0.3.2-test' });
  assert.equal((await updater.check()).status, 'disabled');
  assert.equal((await updater.download()).ok, false);
  assert.deepEqual(requests, [api + '/latest']);
});

for (const releaseOverrides of [{ draft: true }, { prerelease: true }, { tag_name: 'v1.12' }]) {
  test(`tagged checks reject mismatched or unpublished releases ${JSON.stringify(releaseOverrides)}`, async t => {
    const { updater, requests } = await fixture(t, { releaseOverrides });
    assert.equal((await updater.debugReinstall('v1.11')).status, 'error');
    assert.deepEqual(requests, [api + '/tags/v1.11']);
  });
}

test('only GitHub release asset redirects can receive requests', async t => {
  const { updater, requests, url, dir } = await fixture(t, { redirect: 'https://evil.example/test' });
  assert.equal((await updater.debugReinstall('v1.11')).status, 'error');
  assert.deepEqual(requests, [api + '/tags/v1.11', url]);
  assert.deepEqual(await fs.readdir(dir), []);
});

for (const source of [Buffer.alloc(payload.length), payload.subarray(1), Buffer.concat([payload, payload])]) {
  test(`wrong content (${source.length} bytes) is discarded before install`, async t => {
    const { updater, dir, calls } = await fixture(t, { source });
    assert.equal((await updater.debugReinstall('v1.11')).status, 'error');
    assert.deepEqual(await fs.readdir(dir), []);
    assert.equal((await updater.install()).ok, false);
    assert.deepEqual(calls, ['updateCapabilities']);
  });
}

test('tampering after download fails before service shutdown', async t => {
  const { updater, target, control, calls } = await fixture(t);
  await updater.debugReinstall('v1.11');
  control.accepted = true;
  await fs.writeFile(target, Buffer.alloc(payload.length));
  assert.equal((await updater.install()).status, 'error');
  assert.deepEqual(calls, ['updateCapabilities', 'confirmUpdate']);
});

for (const [mode, action] of [
  ['windows-installer', 'open'], ['macos-dmg', 'open'], ['linux-manual', 'show'], ['linux-appimage', 'quit']
]) {
  test(`${mode} uses a verified native handoff and then quits`, async t => {
    const { updater, control, calls } = await fixture(t, { mode, action });
    assert.equal((await updater.debugReinstall('1.11')).status, 'downloaded');
    control.accepted = true;
    assert.equal((await updater.install()).status, 'installing');
    assert.deepEqual(calls.slice(1), [
      'confirmUpdate', 'beforeInstall', 'applyUpdate', ...(action === 'quit' ? [] : ['openPath']), 'app.quit'
    ]);
  });
}

for (const action of ['reject', 'open']) {
  test(`failed installer handoff (${action}) keeps Launcher open and resumes paused services`, async t => {
    const { updater, control, calls } = await fixture(t, { mode: 'windows-installer', action, open: false });
    await updater.debugReinstall('v1.11');
    control.accepted = true;
    const failed = await updater.install();
    assert.equal(failed.status, action === 'open' ? 'downloaded' : 'error');
    assert.deepEqual(calls.slice(1), [
      'confirmUpdate', 'beforeInstall', 'applyUpdate', ...(action === 'open' ? ['openPath'] : []), 'resume'
    ]);
    if (action === 'open') {
      assert.equal(failed.blocked, true);
      control.open = true;
      assert.equal((await updater.install()).status, 'installing');
      assert.deepEqual(calls.slice(-5), ['confirmUpdate', 'beforeInstall', 'applyUpdate', 'openPath', 'app.quit']);
    }
  });
}

test('Windows installer selection uses the native machine reported by Rune', async t => {
  const arch = process.arch === 'x64' ? 'arm64' : 'x64';
  const { updater, url, requests } = await fixture(t, { mode: 'windows-installer', arch });
  assert.equal((await updater.debugReinstall('v1.11')).status, 'downloaded');
  assert.ok(url.endsWith('-windows-' + arch + '.exe'));
  assert.ok(requests.includes(url));
});

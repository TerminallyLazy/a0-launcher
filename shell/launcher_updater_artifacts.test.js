'use strict';

const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const test = require('node:test');
const { stageDownload, cleanupWindowsInstaller } = require('./launcher_updater_artifacts');

test('staging never replaces a running AppImage in the download directory', async t => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'launcher-image-'));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const bytes = Buffer.from('synthetic image');
  t.mock.method(globalThis, 'fetch', async () => new Response(bytes));
  const asset = {
    mode: 'linux-manual', name: 'a0-launcher-1.11-linux-x64.AppImage',
    sha256: createHash('sha256').update(bytes).digest('hex'), size: bytes.length
  };
  const stage = () => stageDownload(asset, root, () => {});
  const file = await stage();
  const before = await fs.stat(file);
  asset.mode = 'linux-appimage';
  assert.equal(await stage(), file);
  assert.equal((await fs.stat(file)).ino, before.ino);
  await fs.writeFile(file, 'different image');
  const retry = await stage();
  assert.equal(path.dirname(path.dirname(retry)), path.dirname(file));
  assert.match(path.basename(path.dirname(retry)), /^retry-[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
  assert.equal(path.basename(retry), asset.name);
  assert.deepEqual(await fs.readFile(retry), bytes);
  assert.equal((await fs.stat(file)).ino, before.ino);
  assert.equal(await fs.readFile(file, 'utf8'), 'different image');
  assert.deepEqual((await fs.readdir(path.dirname(file))).sort(), [asset.name, path.basename(path.dirname(retry))]);
});

async function windowsDownload(t) {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'launcher-installer-'));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const userDataPath = path.join(root, 'test-profile');
  const bytes = Buffer.from('synthetic Windows installer');
  t.mock.method(globalThis, 'fetch', async () => new Response(bytes));
  const asset = {
    mode: 'windows-installer', version: 'v1.11', name: `a0-launcher-1.11-windows-${process.arch}.exe`,
    sha256: createHash('sha256').update(bytes).digest('hex'), size: bytes.length
  };
  const stage = () => stageDownload(asset, userDataPath, () => {});
  const clean = options => cleanupWindowsInstaller({
    packaged: true, platform: 'win32', userDataPath, version: '1.11.0', ...options
  });
  const dir = userDataPath + '-rune-updates';
  const file = path.join(dir, asset.name);
  return { stage, clean, dir, file, marker: file + '.receipt.json', bytes, asset };
}

test('only the matching packaged Windows build removes its verified installer and receipt', async t => {
  const { stage, clean, dir, file, marker, bytes } = await windowsDownload(t);
  assert.equal(await stage(), file);
  await fs.writeFile(path.join(dir, 'unrelated.exe'), bytes);
  for (const options of [{ packaged: false }, { platform: 'darwin' }, { version: '1.12' },
    { arch: process.arch === 'x64' ? 'arm64' : 'x64' }]) {
    assert.equal(await clean(options), false);
  }
  assert.deepEqual(await fs.readFile(file), bytes);
  assert.ok((await fs.stat(marker)).size <= 256);
  assert.equal(await clean(), true);
  assert.deepEqual(await fs.readdir(dir), ['unrelated.exe']);
  assert.equal(await clean(), false);
});

test('a cross-architecture Windows handoff leaves cleanup to the target build', async t => {
  const { stage, clean, asset } = await windowsDownload(t);
  asset.arch = process.arch === 'x64' ? 'arm64' : 'x64';
  asset.name = `a0-launcher-1.11-windows-${asset.arch}.exe`;
  await stage();
  assert.equal(await clean(), false);
  assert.equal(await clean({ arch: asset.arch }), true);
});

test('failed downloads, altered installers and invalid receipts cannot authorize cleanup', async t => {
  const { stage, clean, dir, file, marker, bytes, asset } = await windowsDownload(t);
  asset.size++;
  await assert.rejects(stage(), /digest/);
  assert.deepEqual(await fs.readdir(dir), []);
  asset.size--;
  await stage();
  const receipt = JSON.parse(await fs.readFile(marker, 'utf8'));
  await fs.writeFile(file, Buffer.alloc(bytes.length));
  assert.equal(await clean(), false);
  await fs.writeFile(file, bytes);
  for (const change of [{ version: 'v1.12' }, { arch: 'ia32' }, { size: bytes.length + 1 },
    { sha256: '0'.repeat(64) }, { extra: 'x'.repeat(256) }]) {
    await fs.writeFile(marker, JSON.stringify({ ...receipt, ...change }));
    assert.equal(await clean(), false);
  }
  await fs.unlink(marker);
  assert.equal(await clean(), false);
  assert.deepEqual(await fs.readFile(file), bytes);
});

test('Windows cleanup refuses redirected installer, receipt and update directory paths', async t => {
  const { stage, clean, dir, file, marker, bytes } = await windowsDownload(t);
  await stage();
  // Windows file symlinks require privileges. Directory junctions do not.
  if (process.platform !== 'win32') {
    for (const entry of [file, marker]) {
      await fs.rename(entry, entry + '.real');
      await fs.symlink(entry + '.real', entry);
      assert.equal(await clean(), false);
      assert.ok((await fs.lstat(entry)).isSymbolicLink());
      await fs.unlink(entry);
      await fs.rename(entry + '.real', entry);
    }
  }
  await fs.rename(dir, dir + '.real');
  await fs.symlink(dir + '.real', dir, 'junction');
  assert.equal(await clean(), false);
  assert.deepEqual(await fs.readFile(file), bytes);
});

'use strict';

const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const test = require('node:test');
const { stageDownload } = require('./launcher_updater_artifacts');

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
  await assert.rejects(stage(), /digest/);
  assert.equal(await fs.readFile(file, 'utf8'), 'different image');
  assert.deepEqual(await fs.readdir(path.dirname(file)), [asset.name]);
});

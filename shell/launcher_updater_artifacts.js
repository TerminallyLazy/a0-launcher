'use strict';

const { createHash, randomUUID } = require('node:crypto');
const fs = require('node:fs/promises');
const path = require('node:path');

async function fetchAsset(url, signal = AbortSignal.timeout(10 * 60 * 1000)) {
  for (let hop = 0; hop < 4; hop++) {
    const response = await fetch(url, { redirect: 'manual', signal });
    if (response.status === 200) return response;
    await response.body?.cancel();
    if (![301, 302, 303, 307, 308].includes(response.status)) break;
    const location = new URL(response.headers.get('location'));
    if (location.protocol !== 'https:' || location.username || location.password || location.port ||
        !['release-assets.githubusercontent.com', 'objects.githubusercontent.com'].includes(location.hostname)) break;
    url = location.href;
  }
  throw new Error('Could not fetch release asset');
}

async function verifyStream(stream, asset, writeChunk) {
  const hash = createHash('sha256');
  let size = 0;
  for await (const chunk of stream) {
    size += chunk.length;
    if (size > asset.size) throw new Error('Unexpected download size');
    hash.update(chunk);
    if (writeChunk) await writeChunk(chunk, size / asset.size);
  }
  if (size !== asset.size || hash.digest('hex') !== asset.sha256) throw new Error('Incorrect download digest');
}

async function stageDownload(asset, userDataPath, onProgress) {
  if (!path.isAbsolute(userDataPath)) throw new Error('Invalid update directory');
  // The Windows installer temporarily moves the profile while removing
  // legacy installations. It cannot move a running executable on Windows.
  const dir = asset.mode === 'windows-installer'
    ? path.join(path.dirname(userDataPath), path.basename(userDataPath) + '-rune-updates')
    : path.join(userDataPath, 'launcher-updates');
  await fs.mkdir(dir, { recursive: true, mode: 0o700 });
  if (!(await fs.lstat(dir)).isDirectory()) throw new Error('Invalid update directory');

  const file = path.join(dir, asset.name);
  const temporary = path.join(dir, `.${randomUUID()}.partial`);
  const handle = await fs.open(temporary, 'wx', 0o600);
  try {
    try {
      const response = await fetchAsset(asset.url);
      let last = 0;
      await verifyStream(response.body, asset, async (chunk, fraction) => {
        await handle.writeFile(chunk);
        if (fraction - last >= 0.01) {
          last = fraction;
          onProgress(fraction);
        }
      });
      await handle.sync();
    } finally {
      await handle.close();
    }
    if (asset.mode === 'linux-appimage' || asset.mode === 'linux-manual') {
      // A manually installed AppImage can still be running from this folder.
      // Publish without replacing an existing path, including a live image.
      try {
        await fs.link(temporary, file);
      } catch (error) {
        if (error.code !== 'EEXIST') throw error;
        await verifyDownload({ ...asset, path: file });
      }
      await fs.unlink(temporary);
    } else {
      await fs.rename(temporary, file);
    }
    return file;
  } catch (error) {
    await fs.rm(temporary, { force: true }).catch(() => {});
    throw error;
  }
}

// Recheck after a possibly long delay at the confirmation prompt and before
// stopping any services. Rune verifies again on the native install boundary.
async function verifyDownload(asset) {
  const stat = await fs.lstat(asset.path);
  if (!stat.isFile() || stat.size !== asset.size) throw new Error('Invalid update file');
  const file = await fs.open(asset.path, 'r');
  try {
    await verifyStream(file.createReadStream({ autoClose: false }), asset);
  } finally {
    await file.close();
  }
}

module.exports = { stageDownload, verifyDownload, fetchAsset, verifyStream };

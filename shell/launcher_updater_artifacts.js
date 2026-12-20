'use strict';

const { createHash, randomUUID } = require('node:crypto');
const { constants } = require('node:fs');
const fs = require('node:fs/promises');
const path = require('node:path');
const { formatLauncherVersion } = require('./launcher_update');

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

function windowsUpdateDirectory(userDataPath) {
  // The Windows installer temporarily moves the profile while removing
  // legacy installations. It cannot move a running executable on Windows.
  return path.join(path.dirname(userDataPath), path.basename(userDataPath) + '-rune-updates');
}

async function stageDownload(asset, userDataPath, onProgress) {
  if (!path.isAbsolute(userDataPath)) throw new Error('Invalid update directory');
  const dir = asset.mode === 'windows-installer'
    ? windowsUpdateDirectory(userDataPath)
    : path.join(userDataPath, 'launcher-updates');
  await fs.mkdir(dir, { recursive: true, mode: 0o700 });
  if (!(await fs.lstat(dir)).isDirectory()) throw new Error('Invalid update directory');

  let file = path.join(dir, asset.name);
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
        try {
          await verifyDownload({ ...asset, path: file });
        } catch {
          // A rebuilt release can have the same name as a running image.
          const retry = path.join(dir, `retry-${randomUUID()}`);
          await fs.mkdir(retry, { mode: 0o700 });
          file = path.join(retry, asset.name);
          try {
            await fs.link(temporary, file);
          } catch (failure) {
            await fs.rmdir(retry).catch(() => {});
            throw failure;
          }
        }
      }
      await fs.unlink(temporary);
    } else {
      await fs.rename(temporary, file);
      if (asset.mode === 'windows-installer') {
        const { version, sha256, size } = asset;
        // An emulated x64 worker can download the native ARM64 installer.
        const receipt = JSON.stringify({ version, arch: asset.arch || process.arch, sha256, size });
        // Cleanup is optional. Never replace a pre-existing file or symlink.
        await fs.writeFile(file + '.receipt.json', receipt, { flag: 'wx', mode: 0o600 }).catch(() => {});
      }
    }
    return file;
  } catch (error) {
    await fs.rm(temporary, { force: true }).catch(() => {});
    throw error;
  }
}

function sameFile(before, after) {
  return after.isFile() && before.dev === after.dev && before.ino === after.ino &&
    before.size === after.size && before.ctimeMs === after.ctimeMs;
}

// Recheck after a possibly long delay at the confirmation prompt and before
// stopping any services. Rune verifies again on the native install boundary.
async function verifyDownload(asset) {
  const stat = await fs.lstat(asset.path);
  if (!stat.isFile() || stat.size !== asset.size) throw new Error('Invalid update file');
  const file = await fs.open(asset.path, constants.O_RDONLY | (constants.O_NOFOLLOW || 0));
  try {
    if (!sameFile(stat, await file.stat())) throw new Error('Update file changed');
    await verifyStream(file.createReadStream({ autoClose: false }), asset);
    return stat;
  } finally {
    await file.close();
  }
}

// The installer can still be locked when NSIS starts the new Launcher. Leave
// its receipt intact on failure and retry on the next start of this version.
async function cleanupWindowsInstaller({ packaged, userDataPath, version, platform = process.platform, arch = process.arch }) {
  if (!packaged || platform !== 'win32' || !['arm64', 'x64'].includes(arch)) return false;
  try {
    const tag = formatLauncherVersion(version);
    if (!tag || !path.isAbsolute(userDataPath)) return false;
    const dir = windowsUpdateDirectory(userDataPath);
    if (!(await fs.lstat(dir)).isDirectory()) return false;
    // Derive the only eligible path from this build, never from receipt data.
    const file = path.join(dir, `a0-launcher-${tag.slice(1)}-windows-${arch}.exe`);
    const marker = file + '.receipt.json';
    const stat = await fs.lstat(marker);
    if (!stat.isFile() || stat.size <= 0 || stat.size > 256) return false;
    const handle = await fs.open(marker, constants.O_RDONLY | (constants.O_NOFOLLOW || 0));
    const bytes = Buffer.alloc(stat.size);
    try {
      if (!sameFile(stat, await handle.stat()) || (await handle.read(bytes)).bytesRead !== stat.size) return false;
    } finally {
      await handle.close();
    }
    const receipt = JSON.parse(bytes.toString('utf8'));
    const { sha256, size } = receipt;
    if (receipt.version !== tag || receipt.arch !== arch || typeof sha256 !== 'string' ||
        !/^[0-9a-f]{64}$/.test(sha256) || !Number.isSafeInteger(size) || size <= 0 || size > 1024 ** 3) return false;

    const installer = await verifyDownload({ path: file, size, sha256 });
    if (!(await fs.lstat(dir)).isDirectory() || !sameFile(stat, await fs.lstat(marker)) ||
        !sameFile(installer, await fs.lstat(file))) return false;
    await fs.unlink(file);
    await fs.unlink(marker);
    return true;
  } catch {
    return false;
  }
}

module.exports = { stageDownload, verifyDownload, fetchAsset, verifyStream, cleanupWindowsInstaller };

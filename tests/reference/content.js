'use strict';

const fs = require('node:fs/promises');
const path = require('node:path');
const { createHash, randomUUID } = require('node:crypto');
const { formatLauncherVersion } = require('./launcher_update');

const { fetchAsset, verifyStream } = require('./launcher_updater_artifacts');

const MAX_BUNDLE = 48 * 1024 * 1024;
const BUNDLE = 'content.json';

function resolveContentBundlePath(root, name) {
  if (typeof name !== 'string' || !name || /[\\:\0]/.test(name) ||
      name.split('/').some(segment => !segment || /[. ]$/.test(segment) ||
        /^(con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\.|$)/i.test(segment))) {
    throw new Error('Unsafe Launcher content path.');
  }
  const target = path.resolve(root, name);
  if (!target.startsWith(path.resolve(root) + path.sep)) throw new Error('Invalid content path.');
  return target;
}

function decode(entry) {
  if (typeof entry === 'string') return entry;
  if (typeof entry?.data !== 'string') throw new Error('Invalid content file.');
  if (entry.encoding === 'utf8') return entry.data;
  if (entry.encoding === 'base64') {
    const data = Buffer.from(entry.data, 'base64');
    if (data.toString('base64') === entry.data) return data;
  }
  throw new Error('Unsupported content encoding.');
}

async function extract(bytes, scratch, tag) {
  const bundle = JSON.parse(bytes);
  if (bundle.release_tag !== tag ||
      !bundle.files || typeof bundle.files !== 'object' || Array.isArray(bundle.files) ||
      !Object.hasOwn(bundle.files, 'index.html') || !Object.hasOwn(bundle.files, 'docker_manager.js') ||
      Object.keys(bundle.files).length > 4096) throw new Error('Incomplete Launcher content.');
  const root = await fs.mkdtemp(path.join(scratch, 'interface-'));
  for (const [name, entry] of Object.entries(bundle.files)) {
    const file = resolveContentBundlePath(root, name);
    await fs.mkdir(path.dirname(file), { recursive: true });
    await fs.writeFile(file, decode(entry), { flag: 'wx' });
  }
  return { root, version: tag };
}

function contentAsset(release, repo, tag) {
  if (!release || release.draft !== false || release.prerelease !== false || release.tag_name !== tag ||
      !Array.isArray(release.assets)) return;
  const matches = release.assets.filter(a => a.name === BUNDLE);
  if (matches.length !== 1) return;
  const [asset] = matches;
  const sha256 = /^sha256:([0-9a-f]{64})$/.exec(asset.digest)?.[1];
  const url = 'https://github.com/' + repo + '/releases/download/' + tag + '/' + BUNDLE;
  if (!sha256 || asset.state !== 'uploaded' || asset.browser_download_url !== url ||
      !Number.isSafeInteger(asset.size) || asset.size <= 0 || asset.size > MAX_BUNDLE) return;
  return { url, sha256, size: asset.size };
}

// Cache only the validated archive. Each run extracts a fresh tree under the
// host's private temporary directory, so partially written or stale files can
// never overlay the running interface.
async function readCache(file) {
  try {
    const stat = await fs.lstat(file);
    if (!stat.isFile() || stat.size <= 64 || stat.size > MAX_BUNDLE + 64) return;
    const data = await fs.readFile(file);
    const bytes = data.subarray(64);
    const sha256 = createHash('sha256').update(bytes).digest('hex');
    if (sha256 === data.toString('utf8', 0, 64)) return { bytes, sha256 };
  } catch { /* No usable cache. */ }
}

async function writeCache(file, bytes, sha256) {
  const temp = file + '.' + randomUUID();
  try {
    await fs.mkdir(path.dirname(file), { recursive: true, mode: 0o700 });
    await fs.writeFile(temp, Buffer.concat([Buffer.from(sha256), bytes]), { flag: 'wx', mode: 0o600 });
    await fs.rename(temp, file);
  } catch {
    await fs.rm(temp, { force: true }).catch(() => {});
    console.warn('[launcher] Could not cache this interface.');
  }
}

async function resolveContent({ repo, version, userDataPath, localRepo, scratch, latest }) {
  if (localRepo) return { root: path.join(localRepo, 'app'), version: 'dev-local' };
  const tag = formatLauncherVersion(version);
  const bundled = { root: path.resolve(__dirname, '..', '..', 'app'), version: tag };
  const key = createHash('sha256').update(repo + '/' + tag).digest('hex');
  const file = path.join(userDataPath, 'rune-content', key);
  const [release, cached] = await Promise.all([Promise.resolve(latest).catch(() => null), readCache(file)]);
  const asset = contentAsset(release, repo, tag);
  if (asset && asset.sha256 !== cached?.sha256) {
    try {
      const response = await fetchAsset(asset.url, AbortSignal.timeout(8000));
      const chunks = [];
      await verifyStream(response.body, asset, chunk => chunks.push(chunk));
      const bytes = Buffer.concat(chunks);
      const contents = await extract(bytes, scratch, tag);
      await writeCache(file, bytes, asset.sha256);
      return contents;
    } catch {
      console.warn('[launcher] Using the last available interface.');
    }
  }
  if (cached) {
    try {
      return await extract(cached.bytes, scratch, tag);
    } catch { /* Use the bundled interface. */ }
  }
  return bundled;
}

module.exports = { resolveContent, resolveContentBundlePath };

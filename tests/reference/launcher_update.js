'use strict';

const semver = require('semver');

function normalizeLauncherVersion(value) {
  const raw = String(value || '').trim().replace(/^v/i, '');
  if (!/^\d+\.\d+(\.\d+)?$/.test(raw)) return null;
  return semver.valid(/^\d+\.\d+$/.test(raw) ? `${raw}.0` : raw);
}

function formatLauncherVersion(value) {
  const normalized = normalizeLauncherVersion(value);
  if (!normalized) return '';
  const { major, minor, patch } = semver.parse(normalized);
  return patch === 0 ? `v${major}.${minor}` : `v${normalized}`;
}

function releaseUrlForRepo(repo) {
  if (typeof repo !== 'string' || !/^[A-Za-z0-9-]+\/[A-Za-z0-9_.-]+$/.test(repo)) return '';
  if (/\/\.{1,2}$/.test(repo)) return '';
  return `https://github.com/${repo}/releases/latest`;
}

function assetName(version, mode, arch) {
  if (!['arm64', 'x64'].includes(arch)) return null;
  const prefix = `a0-launcher-${version.slice(1)}-`;
  switch (mode) {
    case 'macos-zip': return `${prefix}macos-${arch}-update.zip`;
    case 'macos-dmg': return `${prefix}macos-${arch}.dmg`;
    case 'windows-installer': return `${prefix}windows-${arch}.exe`;
    case 'linux-appimage':
    case 'linux-manual': return `${prefix}linux-${arch}.AppImage`;
    default: return null;
  }
}

// Only accept the tag, repository, filename and digest from the trusted feed.
// Never follow links from release notes, renderer payloads or a different fork.
function selectLauncherUpdateAsset(release, { repo, mode, arch }) {
  const version = formatLauncherVersion(release?.tag_name);
  if (!version || version !== release.tag_name || !releaseUrlForRepo(repo)) return null;
  const name = assetName(version, mode, arch);
  if (!name || !Array.isArray(release.assets)) return null;

  const url = `https://github.com/${repo}/releases/download/${version}/${name}`;
  const matches = release.assets.filter(asset => asset?.name === name);
  if (matches.length !== 1) return null;
  const [asset] = matches;
  if (asset.state !== 'uploaded' || asset.browser_download_url !== url ||
      !Number.isSafeInteger(asset.size) || asset.size <= 0 || asset.size > 1024 ** 3 ||
      !/^sha256:[0-9a-f]{64}$/.test(asset.digest)) return null;
  return { name, url, version, mode, size: asset.size, sha256: asset.digest.slice(7) };
}

module.exports = {
  formatLauncherVersion, normalizeLauncherVersion, releaseUrlForRepo, selectLauncherUpdateAsset
};

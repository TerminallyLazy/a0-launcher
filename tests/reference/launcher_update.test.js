'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const {
  formatLauncherVersion, normalizeLauncherVersion, releaseUrlForRepo, selectLauncherUpdateAsset
} = require('./launcher_update');

const repo = 'Example/a0-launcher';
const tag = 'v1.11';
const digest = 'sha256:' + 'a'.repeat(64);

function release(suffix) {
  const name = `a0-launcher-1.11-${suffix}`;
  const url = `https://github.com/${repo}/releases/download/${tag}/${name}`;
  return {
    tag_name: tag,
    assets: [{ name, browser_download_url: url, digest, state: 'uploaded', size: 456 }]
  };
}

test('launcher release tags normalize patch zero but preserve nonzero patches', () => {
  assert.equal(normalizeLauncherVersion('v0.5'), '0.5.0');
  assert.equal(normalizeLauncherVersion('0.5.1'), '0.5.1');
  assert.equal(formatLauncherVersion('v0.5.0'), 'v0.5');
  assert.equal(formatLauncherVersion('v0.5.1'), 'v0.5.1');
  for (const value of ['1', '1.5-a', '../1.5', '1.5/test']) assert.equal(formatLauncherVersion(value), '');
});

test('only stable repository shorthands can become release URLs', () => {
  assert.equal(releaseUrlForRepo(repo), 'https://github.com/Example/a0-launcher/releases/latest');
  for (const value of ['org/..', '../other', 'https://github.com/Other/repo', 'org/repo?tag=1']) {
    assert.equal(releaseUrlForRepo(value), '');
  }
});

test('installer selection is exact for each target, including native ARM Windows', () => {
  for (const arch of ['arm64', 'x64']) {
    const targets = {
      'macos-zip': `macos-${arch}-update.zip`,
      'macos-dmg': `macos-${arch}.dmg`,
      'windows-installer': `windows-${arch}.exe`,
      'linux-appimage': `linux-${arch}.AppImage`,
      'linux-manual': `linux-${arch}.AppImage`
    };
    for (const [mode, suffix] of Object.entries(targets)) {
      const metadata = release(suffix);
      const selected = selectLauncherUpdateAsset(metadata, { repo, mode, arch });
      assert.equal(selected.name, metadata.assets[0].name);
      assert.equal(selected.sha256, digest.slice(7));
      for (const other of ['arm', 'ia32', arch === 'x64' ? 'arm64' : 'x64']) {
        assert.equal(selectLauncherUpdateAsset(metadata, { repo, mode, arch: other }), null);
      }
    }
  }
});

test('installer must be an unambiguous uploaded asset of the pinned fork and exact tag', () => {
  const options = { repo, mode: 'windows-installer', arch: 'x64' };
  const metadata = release('windows-x64.exe');
  const [asset] = metadata.assets;
  const url = asset.browser_download_url;
  const mutations = [
    { name: 'unrelated-windows-x64.exe' }, { digest: undefined }, { digest: 'sha256:abc' },
    { size: 0 }, { size: 1024 ** 3 + 1 }, { state: 'starter' },
    ...[url.replace('Example/', 'Other/'), url.replace(tag, 'v1.10'), url.replace('https:', 'http:'),
      url.replace('github.com', 'evil.github.com'), url + '?mirror=evil']
      .map(browser_download_url => ({ browser_download_url }))
  ];
  for (const change of mutations) {
    const modified = { ...metadata, assets: [{ ...asset, ...change }] };
    assert.equal(selectLauncherUpdateAsset(modified, options), null);
  }
  assert.equal(selectLauncherUpdateAsset({ ...metadata, assets: [asset, asset] }, options), null);
});

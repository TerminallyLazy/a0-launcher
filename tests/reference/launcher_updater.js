'use strict';

const path = require('node:path');
const semver = require('semver');
const native = require('./native');
const { stageDownload, verifyDownload } = require('./launcher_updater_artifacts');
const {
  formatLauncherVersion, normalizeLauncherVersion, releaseUrlForRepo, selectLauncherUpdateAsset
} = require('./launcher_update');

function installPrompt(mode, version) {
  switch (mode) {
    case 'macos-zip':
      return { button: 'Install and restart', message: `Replace Launcher with ${version} and restart? The app must have the same signing team.` };
    case 'macos-dmg':
      return { button: 'Open disk image', message: 'Open the verified disk image and quit Launcher? Drag the app into Applications, then open it.' };
    case 'windows-installer':
      return { button: 'Open installer', message: 'Open the installer and quit Launcher? Its GitHub checksum matches. The installer may be unsigned.' };
    case 'linux-appimage':
      return { button: 'Install and restart', message: 'Replace the current AppImage and restart? Its GitHub checksum matches. The AppImage may be unsigned.' };
    case 'linux-manual':
      return { button: 'Show AppImage', message: 'Show the verified AppImage and quit Launcher? Move it to your preferred folder and run it there. The AppImage may be unsigned.' };
    default:
      throw new Error('Unsupported installation');
  }
}

async function getRelease(repo, tag, userInitiated) {
  if (!releaseUrlForRepo(repo)) throw new Error('Invalid repository');
  const endpoint = tag ? `tags/${tag}` : 'latest';
  const response = await fetch(`https://api.github.com/repos/${repo}/releases/${endpoint}`, {
    headers: { Accept: 'application/vnd.github+json' },
    redirect: 'error', signal: AbortSignal.timeout(userInitiated ? 15000 : 4000)
  });
  if (!response.ok) {
    await response.body?.cancel();
    throw new Error('Release lookup failed');
  }
  const chunks = [];
  let size = 0;
  for await (const chunk of response.body) {
    size += chunk.length;
    if (size > 1024 ** 2) throw new Error('Invalid release');
    chunks.push(chunk);
  }
  const release = JSON.parse(Buffer.concat(chunks).toString('utf8'));
  const canonical = formatLauncherVersion(release?.tag_name);
  if (!canonical || release.tag_name !== canonical || (tag && tag !== canonical) ||
      release.draft !== false || release.prerelease !== false) {
    // A new fork can have only experimental releases while its first stable
    // release is being prepared. Never offer one as a stable upgrade.
    if (!tag && !userInitiated) return undefined;
    throw new Error('Invalid release');
  }
  return release;
}

function createUpdater({ repo, version, packaged, publish, beforeInstall, canInstall = () => true, userDataPath }) {
  let release;
  let staged;
  let busy = false;
  let handoff;
  let status = 'idle';

  function report(state, message, extra = {}) {
    status = state;
    const info = { state, version: release?.tag_name || '', message, ...extra };
    publish(info);
    return { ok: state !== 'error' && state !== 'disabled', status: state, ...info };
  }

  async function run(operation) {
    if (busy || status === 'installing') return { ok: false, status: 'busy' };
    if (!packaged) return report('disabled', 'Updates are available in packaged builds.');
    busy = true;
    try {
      return await operation();
    } catch {
      const message = {
        checking: 'Could not check for Launcher updates.',
        downloading: 'Could not download and verify this release.',
        installing: 'Could not install this update. Please try again.'
      }[status];
      return report('error', message || 'Launcher update failed.');
    } finally {
      busy = false;
    }
  }

  async function checkRelease(userInitiated, tag, latest) {
    staged = release = undefined;
    report('checking', 'Checking for updates…');
    release = await (latest ?? getRelease(repo, tag, userInitiated));
    if (!release) return report('disabled', 'No stable Launcher release is available.');
    if (!tag && !semver.gt(normalizeLauncherVersion(release.tag_name), normalizeLauncherVersion(version))) {
      return report('up-to-date', 'Launcher is up to date.');
    }
    return report('update-available', `Launcher ${release.tag_name} is available.`);
  }

  async function download() {
    if (!release || status !== 'update-available') return { ok: false, status };
    const tag = release.tag_name;
    const progress = fraction => report('downloading', `Downloading Launcher ${tag}…`, { progress: fraction });
    progress(0);
    const { mode, arch } = await native.request('updateCapabilities');
    const asset = selectLauncherUpdateAsset(release, { repo, mode, arch });
    if (!asset) return report('error', 'No verifiable download for this platform.');
    const file = await stageDownload({ ...asset, arch }, userDataPath, progress);
    staged = { ...asset, path: file };
    return ready();
  }

  function ready(message) {
    const { button } = installPrompt(staged.mode, staged.version);
    return report('downloaded', message || `Launcher ${staged.version} verified.`, { progress: 1, button });
  }

  function unsaved() {
    return {
      ...ready(), ok: false, blocked: true,
      message: 'Save your Docker project changes in Advanced before installing this update.'
    };
  }

  async function install() {
    if (!staged || status !== 'downloaded') return { ok: false, status };
    if (!canInstall()) return unsaved();
    const { mode, version, sha256, size } = staged;
    const prompt = installPrompt(mode, version);
    if (await native.request('confirmUpdate', { version, repo, ...prompt }) !== true) return ready();
    report('installing', `Preparing Launcher ${version}…`);
    await verifyDownload(staged);
    if (!canInstall()) return unsaved();
    const resume = await beforeInstall();
    // CLI maintenance can be slow. Protect any edits made between the
    // first confirmation and the actual handoff to the platform installer.
    if (!canInstall()) {
      await resume?.();
      return unsaved();
    }
    try {
      const { action } = await native.request('applyUpdate', {
        mode, path: staged.path, sha256, size, version: normalizeLauncherVersion(version)
      });
      if (action === 'open' || action === 'show') {
        const target = action === 'open' ? staged.path : path.dirname(staged.path);
        const opened = await native.request('openPath', { path: target }).catch(() => false);
        if (opened !== true) {
          const message = action === 'show' ? 'Could not show the AppImage. Try again.' : 'Could not open the installer. Try again.';
          await resume?.();
          return { ...ready(message), ok: false, blocked: true };
        }
      } else if (action !== 'restart' && action !== 'quit') {
        throw new Error('Unknown installer response');
      }
      // Keep the recovery callback until Rune accepts the quit. A late
      // unsaved edit can still cause the user to cancel it in the host.
      handoff = { resume };
      native.post(action === 'restart' ? 'app.restart' : 'app.quit');
      return { ok: true, status: 'installing', version };
    } catch (error) {
      handoff = undefined;
      // Launcher stays open when native verification or the installer fails.
      await resume?.();
      throw error;
    }
  }

  return {
    check: ({ userInitiated = false, latest } = {}) => run(() => checkRelease(userInitiated, undefined, latest)),
    download: () => run(download),
    install: () => run(install),
    async quitCancelled() {
      if (!handoff) return;
      const { resume } = handoff;
      handoff = undefined;
      try {
        await resume?.();
      } catch {
        return report('error', 'Quit cancelled. Reopen Launcher to restore Host access.');
      }
      return report('error', 'Quit cancelled. Save your project and reopen Launcher to finish the update.');
    },
    debugReinstall: (value = '') => run(async () => {
      const tag = typeof value === 'string' && formatLauncherVersion(value.trim() || version);
      if (!tag) return report('error', 'Enter a Launcher version such as v1.11.');
      await checkRelease(true, tag);
      return download();
    })
  };
}

module.exports = { createUpdater, getRelease };

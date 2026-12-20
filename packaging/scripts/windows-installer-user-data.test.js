const assert = require('node:assert/strict');
const { createHash, randomUUID } = require('node:crypto');
const { execFile, spawn } = require('node:child_process');
const { once } = require('node:events');
const { createReadStream } = require('node:fs');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { promisify } = require('node:util');
const { test } = require('node:test');
const { readBundle, targetName } = require('./bundle-receipt');
const { parseReleaseVersion } = require('./release-version');
const { PROJECT_ROOT, nsisCompiler } = require('./tooling');
const { verifyResources, resourceDirectory } = require('./desktop-resources');
const { name: packageName, version } = require('../../package.json');
const { resolvePublisher } = require('../../scripts/write-build-info');

const execute = promisify(execFile);
const hostedFixtures = process.env.A0_RUN_WINDOWS_INSTALLER_FIXTURES === '1';
const useBundle = process.env.A0_INSTALLER_BUNDLE !== undefined;
if (useBundle) {
  assert.ok(hostedFixtures, 'The installed bundle test requires hosted Windows fixtures.');
  assert.ok(['x64', 'arm64'].includes(process.arch));
  assert.equal(process.env.A0_INSTALLER_BUNDLE, 'dist/desktop/windows/' + process.arch);
}
if (hostedFixtures) {
  // A misconfigured verification step must fail before any profile writes.
  assert.equal(process.platform, 'win32');
  assert.equal(process.env.GITHUB_ACTIONS, 'true');
  assert.equal(process.env.RUNNER_ENVIRONMENT, 'github-hosted');
}

function fixtureProfiles(id) {
  return ['package', 'product'].map((kind) => {
    const name = kind === 'package' ? 'a0-launcher-installer-test-' + id : 'Launcher Installer Test ' + id;
    const profile = path.resolve(process.env.APPDATA, name);
    const backup = profile + '-installer-backup';
    assert.equal(path.dirname(profile), path.resolve(process.env.APPDATA));
    assert.equal(path.dirname(backup), path.dirname(profile));
    assert.ok(path.basename(profile).endsWith(id));
    return { kind, name, profile, backup };
  });
}

function removeFixtureRoot(root) {
  // Windows can briefly keep a just-exited setup or uninstaller image locked.
  // Retry only scratch cleanup. NSIS must remove the installation and profiles.
  return fs.rm(root, { recursive: true, force: true, maxRetries: 6, retryDelay: 150 });
}

test('Windows installer preserves data across legacy updates, failed extraction, and recovery', {
  skip: useBundle || process.platform !== 'win32' || (process.env.GITHUB_ACTIONS === 'true' && !hostedFixtures)
}, async (t) => {
  const compiler = nsisCompiler();
  try {
    await execute(compiler, ['/VERSION'], { windowsHide: true, timeout: 5000 });
  } catch (error) {
    if (error.code !== 'ENOENT' || process.env.CI || hostedFixtures) throw error;
    t.skip('Install NSIS 3.13 or set MAKENSIS to run this local Windows fixture.');
    return;
  }

  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'a0-installer-data-test-'));
  const id = randomUUID();
  const profiles = fixtureProfiles(id);
  const [{ name }] = profiles;
  const registryKey = `Software\\a0-launcher-installer-tests\\${name}`;
  assert.ok(path.resolve(root).startsWith(path.resolve(os.tmpdir()) + path.sep));
  const fixture = path.join(__dirname, '..', 'platforms', 'windows', 'installer-user-data-fixture.nsi');
  const credentials = Buffer.from([0, 255, 128, 42]);
  async function cleanupProfiles() {
    for (const { profile, backup } of profiles) {
      await fs.rm(profile, { recursive: true, force: true });
      await fs.rm(backup, { recursive: true, force: true });
    }
  }
  try {
    for (const mode of ['success', 'failure', 'package-conflict', 'product-conflict', 'recovery']) {
      for (const { kind, profile, backup } of profiles) {
        await fs.mkdir(path.join(profile, 'docker_manager'), { recursive: true });
        await fs.writeFile(path.join(profile, 'docker_manager', 'state.json'), JSON.stringify({ kind }));
        await fs.writeFile(path.join(profile, 'credentials.bin'), credentials);
        if (mode === 'recovery') await fs.rename(profile, backup);
      }
      await execute(compiler, [
        '/WX', '/DFIXTURE_GUID=' + id, '/DTEST_ROOT=' + root, '/DTEST_CASE=' + mode, fixture
      ], { windowsHide: true, timeout: 60_000 });
      let failure = null;
      await execute(path.join(root, `fixture-${mode}.exe`), ['/S'], { windowsHide: true, timeout: 60_000 }).catch((error) => { failure = error; });
      assert.equal(await fs.readFile(path.join(root, `legacy-${mode}.ran`), 'utf8'), 'done');
      if (mode === 'success' || mode === 'recovery') assert.equal(failure, null);
      else { assert.notEqual(failure, null); assert.ok([1, 2].includes(failure.code), failure.message); }
      for (const { kind, profile, backup } of profiles) {
        const conflict = mode === kind + '-conflict';
        const preserved = conflict ? backup : profile;
        assert.equal(await fs.readFile(path.join(preserved, 'docker_manager', 'state.json'), 'utf8'), JSON.stringify({ kind }));
        assert.deepEqual(await fs.readFile(path.join(preserved, 'credentials.bin')), credentials);
        if (conflict) {
          assert.equal(await fs.readFile(path.join(profile, 'new-user-data.txt'), 'utf8'), 'New state must survive');
        } else {
          await assert.rejects(fs.stat(backup), { code: 'ENOENT' });
        }
      }
      await cleanupProfiles();
    }
  } finally {
    await execute('reg.exe', ['delete', `HKCU\\${registryKey}`, '/f'], { windowsHide: true, timeout: 5000 }).catch(() => {});
    await cleanupProfiles();
    await removeFixtureRoot(root);
  }
});

async function stageBundle(source, name, plan) {
  // Reject redirected output directories, including junctions in parent paths.
  const relative = path.join('dist', 'desktop', 'windows', plan.arch);
  const output = path.join(PROJECT_ROOT, relative);
  assert.equal(path.relative(await fs.realpath(PROJECT_ROOT), await fs.realpath(output)), relative);
  assert.ok((await fs.lstat(path.join(output, packageName + '.bundle.json'))).isFile());
  const directory = readBundle(output, plan)['win-dir'];
  assert.equal(directory, path.join(output, packageName + '-' + targetName(plan.platform, plan.arch)));
  const binary = packageName + '.exe';
  assert.deepEqual((await fs.readdir(directory)).sort(), ['Assets', binary, 'launcher']);
  await fs.cp(directory, source, {
    recursive: true,
    async filter(file) {
      const stat = await fs.lstat(file);
      assert.ok(stat.isDirectory() || stat.isFile(), 'Unexpected link or special file in ' + file);
      return true;
    }
  });
  assert.deepEqual(await fs.readdir(path.join(source, 'Assets')), ['icon.ico']);
  assert.deepEqual((await fs.readdir(resourceDirectory(plan.platform, source))).sort(), [
    'LICENSE', 'app', 'package.json', 'shell'
  ]);
  for (const file of [binary, 'Assets/icon.ico', 'launcher/shell/build-info.json', 'launcher/package.json', 'launcher/app/assets/setup-showcase/slides.json']) {
    const stat = await fs.lstat(path.join(source, file));
    assert.ok(stat.isFile() && stat.size > 0, 'Invalid bundle file ' + file);
  }
  // NSIS derives its expected executable from the disposable package identity.
  await fs.rename(path.join(source, binary), path.join(source, name + '.exe'));
}

async function fileDigest(file) {
  const hash = createHash('sha256');
  for await (const chunk of createReadStream(file)) hash.update(chunk);
  return hash.digest('hex');
}

async function uninstallFixture(root, target, uninstaller, options) {
  const copy = path.join(root, uninstaller);
  await fs.copyFile(path.join(target, uninstaller), copy);

  // Wait for the actual NSIS uninstall process. _?= must be last and unquoted
  // even if the installation path contains spaces. Quote only the image name.
  const child = spawn(copy, ['/S', '_?=' + target], {
    ...options, argv0: '"' + copy + '"', windowsVerbatimArguments: true, stdio: 'inherit'
  });
  const [code, signal] = await once(child, 'close');
  assert.equal(code, 0, 'NSIS uninstall failed (' + (signal || code) + ')');
}

// Use a hosted, disposable Windows runner for real installer and registry operations.
// Distinct test GUID, shortcuts, executable, profile and install folder on every run.
test('native setup installs static resources, preserves settings on reinstall and removes them on uninstall', {
  skip: !hostedFixtures
}, async (t) => {
  const id = randomUUID();
  const profiles = fixtureProfiles(id);
  const [{ name }, { name: product }] = profiles;
  const root = await fs.mkdtemp(path.join(os.tmpdir(), name));
  const source = path.join(root, 'win-dir');
  const target = path.join(process.env.LOCALAPPDATA, 'Programs', name);
  const executable = path.join(target, name + '.exe');
  const setup = path.join(root, 'a0-launcher-windows-' + process.arch + '-fixture.exe');
  const uninstaller = 'Uninstall ' + product + '.exe';
  const options = { windowsHide: true, timeout: useBundle ? 180_000 : 60_000 };
  const { semver, releaseVersion } = parseReleaseVersion(version);
  const plan = { platform: 'windows', arch: process.arch, version: semver, releaseVersion, githubRepo: resolvePublisher().githubRepo };
  t.after(() => removeFixtureRoot(root));
  if (useBundle) {
    await stageBundle(source, name, plan);
  } else {
    await fs.mkdir(path.join(source, 'launcher', 'shell'), { recursive: true });
    await fs.mkdir(path.join(source, 'Assets'));
    await fs.copyFile(path.join(PROJECT_ROOT, 'shell/assets/icon.ico'), path.join(source, 'Assets', 'icon.ico'));
    await fs.writeFile(path.join(source, name + '.exe'), 'fixture');
    await fs.mkdir(path.join(source, 'launcher', 'app', 'assets', 'setup-showcase'), { recursive: true });
    await fs.writeFile(path.join(source, 'launcher', 'app', 'assets', 'setup-showcase', 'slides.json'), '[]');
    await fs.writeFile(path.join(source, 'launcher', 'package.json'), '{}');
    await fs.writeFile(path.join(source, 'launcher', 'shell', 'build-info.json'), '{}');
  }
  await execute(nsisCompiler(), [
    '/V2', '/WX', '/DVERSION=' + semver, '/DARCH=' + process.arch, '/DFIXTURE_GUID=' + id,
    '/DAPP_DIR=' + source,
    '/DOUTPUT_FILE=' + setup, path.resolve(__dirname, '../platforms/windows/installer.nsi')
  ], options);
  const payload = new Map();
  for (const file of [name + '.exe', 'launcher/app/assets/setup-showcase/slides.json', 'launcher/package.json', 'launcher/shell/build-info.json']) {
    payload.set(file, await fileDigest(path.join(source, file)));
  }
  async function verifyInstalledFiles() {
    for (const [file, digest] of payload) {
      assert.equal(await fileDigest(path.join(target, file)), digest, 'Unexpected installed ' + file);
    }
  }
  // Reinstall also invokes an uninstaller. Keep both runs in a private TEMP.
  const temp = path.join(root, 'temp');
  const sentinel = path.join(temp, 'unrelated.txt');
  const installerOptions = { ...options, env: { ...process.env, TEMP: temp, TMP: temp } };
  await fs.mkdir(temp);
  await fs.writeFile(sentinel, 'keep');
  await execute(setup, ['/S'], installerOptions);
  try {
    await verifyInstalledFiles();
    for (const { kind, profile } of profiles) {
      await fs.mkdir(path.join(profile, 'docker_manager'), { recursive: true });
      await fs.writeFile(path.join(profile, 'docker_manager', 'state.json'), JSON.stringify({ kind }));
    }
    await execute(setup, ['/S', '--updated'], installerOptions);
    assert.equal(await fs.readFile(sentinel, 'utf8'), 'keep');
    await verifyInstalledFiles();
    for (const { kind, profile } of profiles) {
      assert.equal(await fs.readFile(path.join(profile, 'docker_manager', 'state.json'), 'utf8'), JSON.stringify({ kind }));
    }
    if (useBundle) {
      verifyResources(resourceDirectory(plan.platform, target), plan);
      await execute(process.execPath, [path.join(PROJECT_ROOT, 'scripts/smoke.js'), executable], options);
      console.log('[smoke] Reinstalled Windows ' + process.arch + ' launcher and Rust service passed.');
    }
  } finally {
    await uninstallFixture(root, target, uninstaller, installerOptions);
    assert.equal(await fs.readFile(sentinel, 'utf8'), 'keep');
    for (const removed of [target, ...profiles.flatMap(({ profile, backup }) => [profile, backup])]) {
      await assert.rejects(fs.lstat(removed), { code: 'ENOENT' });
    }
    console.log('[uninstall] Windows ' + process.arch + ' installation and profiles removed, unrelated temp file preserved.');
  }
});

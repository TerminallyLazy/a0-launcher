const assert = require('node:assert/strict');
const { randomUUID } = require('node:crypto');
const { execFile } = require('node:child_process');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { promisify } = require('node:util');
const { test } = require('node:test');
const { nsisCompiler } = require('./tooling');

const execute = promisify(execFile);
const hostedFixtures = process.env.A0_RUN_WINDOWS_INSTALLER_FIXTURES === '1';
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

test('Windows installer preserves data across legacy updates, failed extraction, and recovery', {
  skip: process.platform !== 'win32' || (process.env.GITHUB_ACTIONS === 'true' && !hostedFixtures)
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
    await fs.rm(root, { recursive: true, force: true });
  }
});

// Use a hosted, disposable Windows runner for real installer and registry operations.
// Distinct test GUID, shortcuts, executable, profile and install folder on every run.
test('native setup installs the worker, preserves settings on reinstall and removes them on uninstall', {
  skip: !hostedFixtures
}, async (t) => {
  const id = randomUUID();
  const profiles = fixtureProfiles(id);
  const [{ name }, { name: product }] = profiles;
  const root = await fs.mkdtemp(path.join(os.tmpdir(), name));
  const source = path.join(root, 'win-dir');
  const target = path.join(process.env.LOCALAPPDATA, 'Programs', name);
  const executable = path.join(target, name + '.exe');
  const setup = path.join(root, 'a0-launcher-windows-x64-fixture.exe');
  const uninstaller = 'Uninstall ' + product + '.exe';
  const options = { windowsHide: true, timeout: 60000 };
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  await fs.mkdir(path.join(source, 'launcher', 'shell'), { recursive: true });
  await fs.mkdir(path.join(source, 'Assets'));
  await fs.copyFile(path.resolve(__dirname, '../../shell/assets/icon.ico'), path.join(source, 'Assets', 'icon.ico'));
  await fs.writeFile(path.join(source, name + '.exe'), 'fixture');
  await fs.writeFile(path.join(source, 'launcher', 'node.exe'), 'interpreter');
  await fs.writeFile(path.join(source, 'launcher', 'shell', 'main.js'), 'worker');
  await execute(nsisCompiler(), [
    '/V2', '/WX', '/DVERSION=1.11.0', '/DARCH=' + process.arch, '/DFIXTURE_GUID=' + id,
    '/DAPP_DIR=' + source,
    '/DOUTPUT_FILE=' + setup, path.resolve(__dirname, '../platforms/windows/installer.nsi')
  ], options);
  await execute(setup, ['/S'], options);
  assert.equal(await fs.readFile(executable, 'utf8'), 'fixture');
  assert.equal(await fs.readFile(path.join(target, 'launcher', 'shell', 'main.js'), 'utf8'), 'worker');
  for (const { kind, profile } of profiles) {
    await fs.mkdir(path.join(profile, 'docker_manager'), { recursive: true });
    await fs.writeFile(path.join(profile, 'docker_manager', 'state.json'), JSON.stringify({ kind }));
  }
  await execute(setup, ['/S', '--updated'], options);
  for (const { kind, profile } of profiles) {
    assert.equal(await fs.readFile(path.join(profile, 'docker_manager', 'state.json'), 'utf8'), JSON.stringify({ kind }));
  }
  assert.equal(await fs.readFile(path.join(target, 'launcher', 'node.exe'), 'utf8'), 'interpreter');
  await fs.copyFile(path.join(target, uninstaller), path.join(root, uninstaller));
  await execute(path.join(root, uninstaller), ['/S', '_?=' + target], options);
  for (const removed of [executable, ...profiles.flatMap(({ profile, backup }) => [profile, backup])]) {
    await assert.rejects(fs.stat(removed), { code: 'ENOENT' });
  }
});

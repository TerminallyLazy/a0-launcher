'use strict';

// Run only with the Node interpreter extracted from the fork's verification
// AppImage. Do not start shell/main.js (updates, CLI maintenance, real profiles).
const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const { randomUUID } = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');
const { setTimeout: delay } = require('node:timers/promises');

function checkRunner() {
  const env = process.env;
  assert.ok(process.platform === 'linux' && process.arch === 'x64' &&
    env.A0_RUN_DOCKER_FIXTURE === '1' && env.GITHUB_ACTIONS === 'true' &&
    env.RUNNER_ENVIRONMENT === 'github-hosted' && env.GITHUB_EVENT_NAME === 'push' &&
    env.GITHUB_REPOSITORY === 'TerminallyLazy/a0-launcher' &&
    env.GITHUB_REF === 'refs/heads/codex/migrate-to-rune',
    'Docker verification requires the opted-in hosted Linux x64 fork build.');
  const temp = fs.realpathSync(env.RUNNER_TEMP);
  assert.ok(process.execPath.startsWith(temp + '/') &&
    process.execPath.endsWith('/squashfs-root/usr/share/a0-launcher/launcher/node'),
    'Use the packaged Node executable from the extracted AppImage.');
  return temp;
}

// Import a single local executable. No base image, registry or build cache.
// The non-root process can only report the marker from its read-only workspace.
function importFixture(root, image) {
  const options = { cwd: root, timeout: 30_000, maxBuffer: 4 * 1024 * 1024 };
  execFileSync('cc', ['-static', '-Os', '-s', '-o', 'fixture', '-x', 'c', '-'], {
    ...options,
    input: [
      '#include <stdio.h>',
      '#include <unistd.h>',
      'int main(void) {',
      '  FILE *file = fopen("/a0/usr/marker", "r");',
      '  char line[128];',
      '  if (!file || !fgets(line, sizeof line, file) || getuid() == 0) return 1;',
      '  puts(line); fflush(stdout);',
      '  pause();',
      '}'
    ].join('\n')
  });
  const input = execFileSync('tar', ['-cf', '-', 'fixture'], options);
  execFileSync('docker', ['image', 'import', '-', image], { ...options, input });
}

async function expectMarker(manager, id, marker) {
  for (let attempt = 0; attempt < 50; attempt++) {
    const { lines } = await manager.getLocalInstanceLogs(id);
    if (lines.some(event => event.stream === 'stdout' && event.line.endsWith(marker))) return;
    await delay(100);
  }
  assert.fail('Missing container log from the mounted workspace');
}

async function run(root) {
  const name = 'rune-' + randomUUID();
  const repo = 'launcher-fixture/' + name;
  const image = repo + ':local';
  const workspace = path.join(root, 'workspace');
  const marker = path.join(workspace, 'marker');
  process.umask(0o022);
  fs.mkdirSync(workspace);
  fs.writeFileSync(marker, name);
  // Update the native environment too, so os.homedir() and child tools agree.
  for (const key of Object.keys(process.env)) delete process.env[key];
  Object.assign(process.env, {
    PATH: '/usr/bin:/bin', HOME: root, TMPDIR: root, XDG_RUNTIME_DIR: root,
    DOCKER_CONFIG: path.join(root, '.docker'), DOCKER_HOST: 'unix:///var/run/docker.sock',
    A0_LAUNCHER_DATA_DIR: path.join(root, 'profile'), A0_BACKEND_IMAGE_REPO: repo
  });

  const shell = path.join(path.dirname(process.execPath), 'shell');
  const manager = require(path.join(shell, 'docker_manager'));
  const { getDocker } = require(path.join(shell, 'docker_adapter/getDocker'));
  const docker = await getDocker({ imageRepo: repo });
  const environment = await docker.getEnvironment();
  assert.equal(environment.dockerHost.raw, process.env.DOCKER_HOST);
  assert.equal(environment.dockerAvailable, true);

  importFixture(root, image);
  let id;
  try {
    ({ containerId: id } = await docker.createContainer({
      name, Image: image, Cmd: ['/fixture'], User: '65534:65534',
      HostConfig: {
        NetworkMode: 'none', ReadonlyRootfs: true, CapDrop: ['ALL'],
        SecurityOpt: ['no-new-privileges'],
        Mounts: [{ Type: 'bind', Source: workspace, Target: '/a0/usr', ReadOnly: true }]
      }
    }));
    await docker.startContainer(id);
    const inventory = await manager.getDockerInventory();
    assert.equal(inventory.runtimeDiagnostics.reachable, true);
    assert.ok(inventory.images.some(item => item.imageRef === image && item.isBackendImage));
    const instance = inventory.containers.find(item => item.containerId === id);
    assert.equal(instance?.state, 'running');
    assert.equal(instance.workspaceStorage.hostPath, workspace);
    await expectMarker(manager, id, name);
    fs.writeFileSync(marker, name + '-restarted');
    await docker.restartContainer(id, { t: 0 });
    await expectMarker(manager, id, name + '-restarted');
    await docker.stopContainer(id, { t: 0 });
    assert.equal((await docker.inspectContainer(id)).State.Running, false);
    await docker.deleteContainer(id);
    id = null;
    assert.equal(fs.readFileSync(marker, 'utf8'), name + '-restarted');
  } finally {
    try {
      if (id) await docker.deleteContainer(id, { force: true });
    } finally {
      await docker.removeLocalImage(image);
    }
  }
  console.log('[docker] Packaged worker verified local inventory, storage, logs and container lifecycle.');
}

const root = fs.mkdtempSync(path.join(checkRunner(), 'launcher-docker-'));
run(root).finally(() => fs.rmSync(root, { recursive: true, force: true }));

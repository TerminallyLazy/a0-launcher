'use strict';

// The runner's build-time Node prepares one isolated fixture for the Rust
// release-profile test. The installed Launcher never loads this file.
const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const { randomUUID } = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');

function checkRunner() {
  const env = process.env;
  assert.ok(process.platform === 'linux' && process.arch === 'x64' &&
    env.A0_RUN_DOCKER_FIXTURE === '1' && env.GITHUB_ACTIONS === 'true' &&
    env.RUNNER_ENVIRONMENT === 'github-hosted' && env.GITHUB_EVENT_NAME === 'push' &&
    env.GITHUB_REPOSITORY === 'TerminallyLazy/a0-launcher' &&
    env.GITHUB_REF === 'refs/heads/codex/migrate-to-rune',
    'Docker verification requires the opted-in hosted Linux x64 fork build.');
  return fs.realpathSync(env.RUNNER_TEMP);
}

// Import a single local executable. No base image, registry or build cache.
// The non-root process can only report the marker from its read-only workspace.
function importFixture(root, image, env) {
  const options = { cwd: root, env, timeout: 30_000, maxBuffer: 4 * 1024 * 1024 };
  execFileSync('cc', ['-static', '-Os', '-s', '-o', 'fixture', '-x', 'c', '-'], {
    ...options,
    input: [
      '#include <stdio.h>',
      '#include <stdlib.h>',
      '#include <string.h>',
      '#include <unistd.h>',
      'int main(void) {',
      '  const char *kept = getenv("FIXTURE_MARKER");',
      '  if (getenv("AUTH_PASSWORD") || getenv("API_KEY_FIXTURE") || !kept || strcmp(kept, "keep")) return 2;',
      '  FILE *file = fopen("/a0/usr/marker", "r");',
      '  char line[128];',
      '  if (!file || !fgets(line, sizeof line, file) || getuid() == 0) return 1;',
      '  puts(line); fflush(stdout);',
      '  pause();',
      '}'
    ].join('\n')
  });
  const input = execFileSync('tar', ['-cf', '-', 'fixture'], options);
  execFileSync('docker', ['image', 'import', '--change', 'ENV API_KEY_FIXTURE=image-default', '-', image],
    { ...options, input });
}

function verify(root) {
  const testName = 'service::live::hosted_engine';
  const records = execFileSync('cargo', [
    'test', '--locked', '--release', '--bin', 'a0-launcher', '--no-run', '--message-format=json-render-diagnostics'
  ], { encoding: 'utf8', maxBuffer: 16 * 1024 * 1024, stdio: ['ignore', 'pipe', 'inherit'] });
  const tests = records.trim().split(/\r?\n/u).map(line => JSON.parse(line))
    .filter(record => record.reason === 'compiler-artifact' && record.profile.test &&
            record.target.name === 'a0-launcher' && record.executable);
  assert.equal(tests.length, 1);
  const name = 'rune-' + randomUUID();
  const repo = 'launcher-fixture/' + name;
  const image = repo + ':local';
  const workspace = path.join(root, 'workspace');
  const env = {
    PATH: '/usr/bin:/bin', HOME: root, TMPDIR: root, XDG_RUNTIME_DIR: root,
    DOCKER_CONFIG: path.join(root, '.docker'), DOCKER_HOST: 'unix:///var/run/docker.sock',
    A0_BACKEND_IMAGE_REPO: repo
  };
  for (const key of ['RUNNER_ENVIRONMENT', 'RUNNER_TEMP', 'GITHUB_ACTIONS', 'GITHUB_EVENT_NAME',
    'GITHUB_REPOSITORY', 'GITHUB_REF', 'A0_RUN_DOCKER_FIXTURE']) env[key] = process.env[key];
  process.umask(0o022);
  fs.mkdirSync(workspace);
  fs.writeFileSync(path.join(workspace, 'marker'), name);
  const options = { env, timeout: 120_000, encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'] };
  const args = ['--exact', testName, '--ignored'];
  const listing = execFileSync(tests[0].executable, [...args, '--list'], options);
  assert.ok(listing.includes(testName + ': test'), 'Missing Rust integration test');
  importFixture(root, image, env);
  try {
    const report = execFileSync(tests[0].executable, [...args, '--nocapture'], options);
    process.stdout.write(report);
    assert.match(report, /1 passed; 0 failed/);
  } finally {
    // On test failure remove only the matching disposable fixture.
    const docker = args => execFileSync('docker', args, { ...options, timeout: 20_000,
      stdio: ['ignore', 'pipe', 'ignore'] }).trim();
    try {
      const actual = docker(['inspect', '--format', '{{.Config.Image}}', name]);
      if (actual === image) docker(['rm', '--force', name]);
    } catch { /* Rust already removed the fixture. */ }
    try { docker(['image', 'rm', image]); } catch { /* Rust already removed the image. */ }
  }
}

const root = fs.mkdtempSync(path.join(checkRunner(), 'launcher-docker-'));
try { verify(root); } finally { fs.rmSync(root, { recursive: true, force: true }); }

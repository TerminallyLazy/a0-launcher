'use strict';

const assert = require('node:assert/strict');
const test = require('node:test');
const path = require('node:path');
const { once } = require('node:events');
const { spawn } = require('node:child_process');
const { createInterface } = require('node:readline');
const fs = require('node:fs/promises');
const os = require('node:os');

test('the reference worker opens local content, scopes calls by window and shuts down on EOF', {
  timeout: 15000
}, async t => {
  const profile = await fs.mkdtemp(path.join(os.tmpdir(), 'rune-service-'));
  const root = path.resolve(__dirname, '..', '..');
  const child = spawn(process.execPath, [path.join(__dirname, 'main.js')], {
    cwd: profile,
    env: {
      ...process.env,
      A0_LAUNCHER_DATA_DIR: profile,
      A0_LAUNCHER_LOCAL_REPO: root,
      A0_LAUNCHER_PACKAGED: '1',
      A0_LAUNCHER_SMOKE: '1',
      A0_LAUNCHER_SMOKE_URL: 'http://127.0.0.1:1/'
    },
    stdio: ['pipe', 'pipe', 'inherit']
  });
  const closed = once(child, 'close');
  t.after(async () => {
    if (child.exitCode == null) child.kill();
    await closed;
    await fs.rm(profile, { recursive: true, force: true });
  });
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  const read = async () => JSON.parse((await lines.next()).value);
  const send = msg => child.stdin.write(JSON.stringify(msg) + '\n');
  const open = await read();
  assert.equal(open.type, 'native');
  assert.equal(open.action, 'startup.open');
  assert.equal(open.payload.root, path.join(root, 'app'));
  send({ type: 'result', id: open.id, payload: true });
  for (const [surface, action] of [
    ['main', 'credentialRead'], ['main', 'openPath'], ['main', 'applyUpdate'],
    ['startup', 'docker-manager:getState'], ['instance-tab-99', 'docker-manager:getState']
  ]) {
    send({ type: 'invoke', id: 2, surface, action });
    assert.match((await read()).error, /unavailable/);
  }
  send({ type: 'invoke', id: 3, surface: 'main', action: 'docker-manager:refresh' });
  const reply = await read();
  assert.equal(reply.id, 3);
  assert.equal(reply.payload.remoteInstances[0].name, 'Rune fixture');
  assert.deepEqual(await fs.readdir(profile), []);
  child.stdin.end();
  assert.deepEqual(await closed, [0, null]);
});

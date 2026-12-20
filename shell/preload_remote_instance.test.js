const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const { test } = require('node:test');

const invocations = [];
const url = 'a0app://content/index.html';
const exposed = {
  crypto: require('node:crypto').webcrypto,
  ipc: { postMessage: (raw) => {
    const { id, action, payload } = JSON.parse(raw);
    invocations.push({ channel: action, body: payload });
    exposed.__a0Receive({ type: 'reply', id, payload: null });
  } },
  addEventListener: () => {}
};
exposed.top = exposed;
const script = fs.readFileSync(require.resolve('./preload'), 'utf8');
const install = vm.runInNewContext(script, { window: exposed, location: { href: url }, URLSearchParams });
install({ url, token: 'fixture' });

test('a subframe or foreign page cannot install the Launcher bridge', () => {
  for (const [href, subframe] of [[url, true], ['https://example.org/', false]]) {
    const window = {};
    window.top = subframe ? {} : window;
    vm.runInNewContext(script, { window, location: { href } })({ url });
    assert.equal(window.dockerManagerAPI, undefined);
  }
  assert.equal(Object.isFrozen(exposed.dockerManagerAPI), true);
  assert.equal(exposed.require, undefined);
  assert.equal(exposed.dockerManagerAPI.invoke, undefined);
});

// An absent field must stay absent: the shell applies every field it receives,
// so an empty name or URL would overwrite the saved one.
test('updateRemoteInstance forwards only the fields it was given', async () => {
  const api = exposed.dockerManagerAPI;
  invocations.length = 0;
  await api.updateRemoteInstance('remote_1', { allowUntrustedCertificate: true });
  await api.updateRemoteInstance('remote_1', {
    name: 'Lab',
    url: 'https://a0.example.com/',
    allowUntrustedCertificate: false
  });
  await api.updateRemoteInstance('remote_1', { name: 42, url: null, allowUntrustedCertificate: 'yes' });

  assert.ok(invocations.every(({ channel }) => channel === 'docker-manager:updateRemoteInstance'));
  assert.deepEqual(invocations.map(({ body }) => body), [
    { id: 'remote_1', allowUntrustedCertificate: true },
    { id: 'remote_1', name: 'Lab', url: 'https://a0.example.com/', allowUntrustedCertificate: false },
    { id: 'remote_1' }
  ]);
});

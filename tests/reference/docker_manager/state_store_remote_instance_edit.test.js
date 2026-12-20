const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const vm = require('node:vm');
const { after, test } = require('node:test');
const { randomUUID } = require('node:crypto');

const testRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'a0-launcher-certificate-trust-'));
const previousDataDir = process.env.A0_LAUNCHER_DATA_DIR;
process.env.A0_LAUNCHER_DATA_DIR = testRoot;
const stateStorePath = require.resolve('./state_store');
delete require.cache[stateStorePath];
const stateStore = require('./state_store');

after(() => {
  fs.rmSync(testRoot, { recursive: true, force: true });
  delete require.cache[stateStorePath];
  if (previousDataDir === undefined) delete process.env.A0_LAUNCHER_DATA_DIR;
  else process.env.A0_LAUNCHER_DATA_DIR = previousDataDir;
});

async function saved(id) {
  return (await stateStore.readRemoteInstances()).find((item) => item.id === id);
}

test('certificate trust is stored only when it is exactly true', async () => {
  const trusted = await stateStore.writeRemoteInstance({
    url: 'https://trusted.example.com:5443/',
    allowUntrustedCertificate: true
  });
  assert.equal((await saved(trusted.id)).allowUntrustedCertificate, true);

  for (const value of [false, 'true', 1, null]) {
    const remote = await stateStore.writeRemoteInstance({
      url: `https://value-${String(value)}.example.com/`,
      allowUntrustedCertificate: value
    });
    assert.equal(Object.hasOwn(await saved(remote.id), 'allowUntrustedCertificate'), false);
  }
});

test('certificate trust survives edits that do not mention it, and can be turned off', async () => {
  const remote = await stateStore.writeRemoteInstance({
    name: 'Lab',
    url: 'https://lab.example.com:5443/',
    allowUntrustedCertificate: true
  });

  await stateStore.writeRemoteInstance({ id: remote.id, name: 'Lab renamed', url: remote.url });
  await stateStore.writeRemoteInstance({ id: remote.id, url: remote.url, color: '#336699' });
  const edited = await saved(remote.id);
  assert.equal(edited.name, 'Lab renamed');
  assert.equal(edited.allowUntrustedCertificate, true);

  await stateStore.writeRemoteInstance({ id: remote.id, url: remote.url, allowUntrustedCertificate: false });
  assert.equal(Object.hasOwn(await saved(remote.id), 'allowUntrustedCertificate'), false);
});

test('an edit cannot move an Instance onto the URL of another one', async () => {
  const first = await stateStore.writeRemoteInstance({ url: 'https://first.example.com/' });
  const second = await stateStore.writeRemoteInstance({ url: 'https://second.example.com/' });

  await assert.rejects(
    stateStore.writeRemoteInstance({ id: second.id, url: 'https://first.example.com/' }),
    /already uses this URL/
  );
  assert.equal((await saved(second.id)).url, 'https://second.example.com/');

  // Adding the same URL again still updates the Instance that has it.
  const again = await stateStore.writeRemoteInstance({ url: 'https://first.example.com/', name: 'First again' });
  assert.equal(again.id, first.id);
  assert.equal((await saved(first.id)).name, 'First again');
});

// Preserve the renderer cache behavior as a fixture for the old manager.
// The native cache is checked directly in src/native/sync.rs.
function upsertRemoteInstance(store, remote = null) {
  if (!remote || typeof remote !== 'object') return;
  const id = typeof remote.id === 'string' ? remote.id.trim() : '';
  const url = typeof remote.url === 'string' ? remote.url.trim() : '';
  if (!id || !url) return;
  const current = Array.isArray(store.remoteInstances) ? store.remoteInstances : [];
  const existing = current.find((item) => item?.id === id) || {};
  store.remoteInstances = [
    ...current.filter((item) => item?.id !== id),
    { ...existing, ...remote, allowUntrustedCertificate: remote.allowUntrustedCertificate === true }
  ];
}

test('trust changes preserve login metadata while origin changes pause sign-in in both caches', async () => {
  const remote = await stateStore.writeRemoteInstance({
    url: 'https://cached.example.com/', allowUntrustedCertificate: true
  });
  await stateStore.writeJson(stateStore.stateFile(), state => ({
    ...state,
    remoteInstanceCredentials: {
      [remote.id]: {
        version: 2, username: 'review-user', credentialId: randomUUID(),
        origin: new URL(remote.url).origin
      }
    }
  }));
  const credentialMetadata = (await stateStore.readRemoteInstanceCredentialsMetadata())[remote.id];
  assert.equal(credentialMetadata.username, 'review-user');
  const current = { ...remote, launcherCredentials: credentialMetadata };
  const published = [];
  const context = vm.createContext({
    stateStore,
    _cachedState: { remoteInstances: [current] },
    _refreshRequestSequence: 0,
    instanceHealthCache: new Map(),
    enrichRemoteInstancesWithHealth: value => value,
    events: { emit: (_name, state) => published.push(state) },
    store: { remoteInstances: [current] }
  });
  const manager = fs.readFileSync(path.join(__dirname, 'index.js'), 'utf8');
  vm.runInContext(
    manager.slice(manager.indexOf('function publishCachedState('), manager.indexOf('function backgroundOperationsSnapshot('))
    + manager.slice(manager.indexOf('async function updateRemoteInstance('), manager.indexOf('async function setRemoteInstanceCredentials(')),
    context
  );
  for (const enabled of [false, true, false]) {
    const updated = await context.updateRemoteInstance(remote.id, { allowUntrustedCertificate: enabled });
    upsertRemoteInstance(context.store, updated);
    context.patchCachedRemoteInstance(remote.id, { launcherCredentials: credentialMetadata });
    for (const record of [context._cachedState.remoteInstances[0], context.store.remoteInstances[0]]) {
      assert.equal(record.allowUntrustedCertificate, enabled);
      assert.deepEqual(record.launcherCredentials, credentialMetadata);
    }
    assert.equal(published.at(-1).remoteInstances[0].allowUntrustedCertificate, enabled);
  }
  assert.equal(Object.hasOwn(await saved(remote.id), 'allowUntrustedCertificate'), false);

  const paused = { instanceId: remote.id, saved: true, needsReentry: true, updatedAt: '' };
  for (const [url, expected] of [
    [remote.url + 'moved', credentialMetadata],
    ['https://cached.example.com:9443/', paused],
    [remote.url, credentialMetadata]
  ]) {
    const updated = await context.updateRemoteInstance(remote.id, { url });
    upsertRemoteInstance(context.store, updated);
    for (const record of [published.at(-1).remoteInstances[0], context.store.remoteInstances[0]]) {
      assert.deepEqual(record.launcherCredentials, expected);
    }
    assert.deepEqual((await stateStore.readRemoteInstanceCredentialsMetadata())[remote.id], expected);
  }
});

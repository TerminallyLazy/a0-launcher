const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { test } = require('node:test');
const native = require('../native');
const store = require('./state_store');

async function fixture(t) {
  const previous = process.env.A0_LAUNCHER_DATA_DIR;
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'a0-credential-'));
  process.env.A0_LAUNCHER_DATA_DIR = root;
  t.after(async () => {
    if (previous === undefined) delete process.env.A0_LAUNCHER_DATA_DIR;
    else process.env.A0_LAUNCHER_DATA_DIR = previous;
    await fs.rm(root, { recursive: true, force: true });
  });
  const secrets = new Map();
  t.mock.method(native, 'request', async (action, { id, secret }) => {
    if (action === 'credentialRead') return { secret: secrets.get(id) ?? null };
    if (action === 'credentialWrite') secrets.set(id, secret);
    else if (action === 'credentialDelete') secrets.delete(id);
    else throw new Error('Unexpected operation');
    return { ok: true };
  });
  return secrets;
}

test('saved passwords stay in the OS store and follow their Instance and origin', async (t) => {
  const secrets = await fixture(t);
  const remote = await store.writeRemoteInstance({ url: 'https://example.test/a0' });
  const credentials = { username: 'fixture', password: ' synthetic secret ' };
  await Promise.all([
    store.writeLocalInstanceCredentials('abc123', credentials),
    store.writeRemoteInstanceCredentials(remote.id, credentials),
    store.writeRetentionPolicy({ keepCount: 4 })
  ]);
  assert.equal(secrets.size, 2);
  assert.equal((await store.readLocalInstanceCredentials('abc123')).password, credentials.password);
  assert.equal((await store.readRetentionPolicy()).keepCount, 4);
  assert.equal((await fs.readFile(store.stateFile(), 'utf8')).includes(credentials.password), false);
  const metadata = (await store.readRemoteInstanceCredentialsMetadata())[remote.id];
  assert.deepEqual(Object.keys(metadata).sort(), ['instanceId', 'saved', 'updatedAt', 'username']);
  await store.writeRemoteInstance({ id: remote.id, url: 'https://example.test/moved' });
  assert.equal((await store.readRemoteInstanceCredentials(remote.id)).password, credentials.password);
  await store.writeRemoteInstance({ id: remote.id, url: 'https://other.example.test/' });
  await assert.rejects(store.readRemoteInstanceCredentials(remote.id), { code: 'CREDENTIALS_UNREADABLE' });
  await store.writeRemoteInstanceCredentials(remote.id, { ...credentials, password: 'replacement' });
  assert.equal(secrets.size, 2);
  await store.deleteRemoteInstance(remote.id);
  await store.deleteLocalInstanceCredentials('abc123');
  assert.equal(secrets.size, 0);
  assert.equal(await store.readRemoteInstanceCredentials(remote.id), null);
});

test('legacy credentials expose re-entry state without their values and survive unrelated edits', async (t) => {
  const secrets = await fixture(t);
  const remote = await store.writeRemoteInstance({ url: 'https://example.test' });
  const legacy = { version: 1, username: 'legacy', encryptedPassword: 'dGVzdA==' };
  await store.writeJson(store.stateFile(), {
    remoteInstances: [remote],
    localInstanceCredentials: { abc123: legacy },
    remoteInstanceCredentials: { [remote.id]: legacy }
  });
  await store.writeRemoteInstance({ id: remote.id, url: remote.url, name: 'Renamed' });
  const state = await store.readJson(store.stateFile(), {});
  assert.deepEqual(state.localInstanceCredentials.abc123, legacy);
  assert.deepEqual(state.remoteInstanceCredentials[remote.id], legacy);
  const status = { saved: true, needsReentry: true, updatedAt: '' };
  assert.deepEqual((await store.readLocalInstanceCredentialsMetadata()).abc123, { containerId: 'abc123', ...status });
  assert.deepEqual((await store.readRemoteInstanceCredentialsMetadata())[remote.id], { instanceId: remote.id, ...status });
  assert.equal(secrets.size, 0);
  await store.writeRemoteInstanceCredentials(remote.id, { username: 'new-user', password: 'test replacement' });
  const updated = (await store.readRemoteInstanceCredentialsMetadata())[remote.id];
  assert.equal(updated.username, 'new-user');
  assert.equal(updated.needsReentry, undefined);
});

test('an unavailable keychain or failed profile write preserves legacy records and never saves plaintext', async (t) => {
  const secrets = await fixture(t);
  const legacy = { version: 1, username: 'legacy', encryptedPassword: 'dGVzdA==' };
  await store.writeJson(store.stateFile(), { localInstanceCredentials: { abc123: legacy, def456: legacy } });
  const credentials = { username: 'fixture', password: 'fresh synthetic secret' };
  const read = () => store.readJson(store.stateFile(), {});
  await assert.rejects(store.readLocalInstanceCredentials('abc123'), { code: 'CREDENTIALS_UNREADABLE' });
  native.request.mock.mockImplementationOnce(async () => { throw new Error(credentials.password); });
  await assert.rejects(store.writeLocalInstanceCredentials('abc123', credentials), (error) =>
    error.code === 'CREDENTIAL_STORAGE_UNAVAILABLE' && !error.message.includes(credentials.password)
  );
  t.mock.method(fs, 'rename', async () => { throw new Error('Read-only fixture'); }, { times: 1 });
  await assert.rejects(store.writeLocalInstanceCredentials('abc123', credentials), /Read-only fixture/);
  assert.equal(secrets.size, 0);
  assert.deepEqual((await read()).localInstanceCredentials.abc123, legacy);
  await store.writeLocalInstanceCredentials('abc123', credentials);
  assert.equal((await store.readLocalInstanceCredentials('abc123')).password, credentials.password);
  assert.deepEqual((await read()).localInstanceCredentials.def456, legacy);
});

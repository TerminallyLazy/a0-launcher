'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const path = require('node:path');
const os = require('node:os');
const { createHash } = require('node:crypto');
const { resolveContent, resolveContentBundlePath } = require('./content');

const tag = 'v1.11';
const repo = 'Example/a0-launcher';
const shipped = path.resolve(__dirname, '..', '..', 'app');
const url = 'https://github.com/' + repo + '/releases/download/' + tag + '/content.json';

function bundle(extra = {}) {
  const files = {
    'index.html': '<h1>fixture</h1>',
    'docker_manager.js': { encoding: 'utf8', data: '/* fixture */' },
    'icons/test.bin': { encoding: 'base64', data: 'AP8=' },
    ...extra
  };
  return Buffer.from(JSON.stringify({ release_tag: tag, files }));
}

function release(bytes) {
  return {
    tag_name: tag, draft: false, prerelease: false,
    assets: [{
      name: 'content.json', state: 'uploaded', browser_download_url: url, size: bytes.length,
      digest: 'sha256:' + createHash('sha256').update(bytes).digest('hex')
    }]
  };
}

test('only verified, complete, same-fork release content can replace the offline interface', async t => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'launcher-content-'));
  t.after(() => fs.rm(dir, { recursive: true, force: true }));
  const params = { userDataPath: dir, scratch: dir, version: '1.11', repo };
  let body = bundle();
  const fetch = t.mock.method(globalThis, 'fetch', async (request, options) => {
    assert.equal(request, url);
    assert.equal(options.redirect, 'manual');
    return new Response(body);
  });
  const latest = release(body);
  assert.equal((await resolveContent({ ...params, latest: { ...latest, tag_name: 'v1.12' } })).root, shipped);
  assert.equal((await resolveContent({ ...params, latest, repo: 'Other/a0-launcher' })).root, shipped);
  assert.equal(fetch.mock.callCount(), 0);

  const load = extra => resolveContent({ ...params, latest: Promise.resolve(latest), ...extra });
  const first = await load();
  assert.equal(first.version, tag);
  assert.deepEqual(await fs.readFile(path.join(first.root, 'icons/test.bin')), Buffer.from([0, 255]));
  await fs.writeFile(path.join(first.root, 'index.html'), 'damaged');
  const next = await load();
  assert.notEqual(first.root, next.root);
  assert.equal(await fs.readFile(path.join(next.root, 'index.html'), 'utf8'), '<h1>fixture</h1>');
  assert.equal(fetch.mock.callCount(), 1);

  body = bundle({ '../outside': 'fail' });
  const unsafe = release(body);
  const fallback = await load({ latest: unsafe });
  assert.equal(await fs.readFile(path.join(fallback.root, 'index.html'), 'utf8'), '<h1>fixture</h1>');
  await assert.rejects(fs.access(path.join(dir, 'outside')), { code: 'ENOENT' });
  body = Buffer.alloc(body.length);
  await load({ latest: unsafe });
  const offline = await load({ latest: Promise.reject(new Error('offline')) });
  assert.notEqual(offline.root, shipped);
  const cache = path.join(dir, 'rune-content');
  const [key] = await fs.readdir(cache);
  await fs.writeFile(path.join(cache, key), Buffer.alloc(120));
  assert.equal((await load({ latest: null })).root, shipped);
});

test('absolute, parent and platform-specific archive paths are rejected before writing', () => {
  for (const name of ['../root', '/abs', 'a/../b', 'a/./c', 'a//c', '..\\test', 'C:/x', 'b:stream', 'NUL.txt', 'a./test']) {
    assert.throws(() => resolveContentBundlePath(os.tmpdir(), name));
  }
});

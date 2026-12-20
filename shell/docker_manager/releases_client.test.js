const assert = require('node:assert/strict');
const { test } = require('node:test');

const { normalizeOfficialReleases, listOfficialReleases } = require('./releases_client');
const stateStore = require('./state_store');

test('official release normalization includes current two-part tags', () => {
  const releases = normalizeOfficialReleases([
    { tag_name: 'v0.9.8', draft: false, prerelease: false, published_at: '2026-01-01T00:00:00Z' },
    { tag_name: 'v1.20', draft: false, prerelease: false, published_at: '2026-06-04T00:00:00Z' },
    { tag_name: 'latest', draft: false, prerelease: false, published_at: '2026-06-05T00:00:00Z' },
    { tag_name: 'v1.21', draft: true, prerelease: false, published_at: '2026-06-06T00:00:00Z' },
    { tag_name: 'v1.19', draft: false, prerelease: true, published_at: '2026-06-03T00:00:00Z' }
  ]);

  assert.deepEqual(releases.map((r) => r.tag), ['v1.20', 'v0.9.8']);
});

test('release discovery follows pagination with Node fetch and retains cached results offline', async (t) => {
  let cache = null;
  t.mock.method(stateStore, 'releasesCacheFile', () => 'fixture');
  t.mock.method(stateStore, 'readJson', async () => cache);
  t.mock.method(stateStore, 'writeJson', async (_, value) => { cache = value; });
  const githubRepo = 'example/fixture';
  const next = 'https://api.github.com/repos/example/fixture/releases?page=2';
  const requests = [];
  t.mock.method(globalThis, 'fetch', async (url) => {
    requests.push(url);
    if (requests.length > 2) throw new Error('Offline');
    return url === next
      ? Response.json([{ tag_name: 'v1.0' }])
      : Response.json([{ tag_name: 'v2.0' }], { headers: { link: '<' + next + '>; rel="next"' } });
  });
  const live = await listOfficialReleases({ githubRepo });
  assert.deepEqual(live.releases.map((r) => r.tag), ['v2.0', 'v1.0']);
  assert.equal(requests[1], next);
  const fallback = await listOfficialReleases({ githubRepo, forceRefresh: true });
  assert.equal(fallback.offline, true);
  assert.deepEqual(fallback.releases, live.releases);
});

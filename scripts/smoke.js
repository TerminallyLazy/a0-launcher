'use strict';

// An external synthetic Instance. No launcher listener, real profile, Docker
// endpoint, credentials, update downloads or CLI installs are used by this test.
const assert = require('node:assert/strict');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const http = require('node:http');
const path = require('node:path');

async function run() {
  const pages = [];
  const probes = [];
  let logins = 0;
  let observed = false;
  let leaked = false;
  const server = http.createServer(async (req, res) => {
    const signedIn = req.headers.cookie?.split(/;\s*/).includes('session=isolated') === true;
    if (req.url === '/login' && req.method === 'POST') {
      let body = '';
      for await (const chunk of req) {
        body += chunk;
        if (body.length > 256) return res.writeHead(400).end();
      }
      if (body !== 'username=fixture&password=synthetic&next=%2Fsigned-in') return res.writeHead(400).end();
      ++logins;
      return res.writeHead(302, { Location: '/signed-in', 'Set-Cookie': 'session=isolated; HttpOnly; Path=/' }).end();
    }
    if (req.url === '/session') {
      probes.push(signedIn);
      return res.end(signedIn ? 'signed-in' : 'guest');
    }
    if (req.url === '/' || req.url === '/signed-in') {
      pages.push([req.url, signedIn]);
      res.writeHead(200, { 'Content-Type': 'text/html', 'Cache-Control': 'no-store' });
      res.end([
        '<!doctype html><title>Test Instance</title><p>Test Instance</p>',
        '<script>',
        'function measure() {',
        ' if (window.dockerManagerAPI || window.launcherAPI || window.electronAPI || window.require || window.__a0Smoke) fetch("/leak");',
        ' if (innerWidth > 320 && innerHeight > 200) fetch("/visible");',
        '}',
        'window.addEventListener("resize", measure); measure();',
        '</script>'
      ].join('\n'));
      return;
    }
    if (req.url === '/leak') leaked = true;
    if (req.url === '/visible') observed = true;
    res.writeHead(204).end();
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  try {
    const binary = process.argv[2];
    const args = binary ? [] : ['run', '--locked', '--bin', 'a0-launcher', '--'];
    const child = spawn(binary ? path.resolve(binary) : 'cargo', [...args, '--smoke-test'], {
      stdio: 'inherit',
      env: { ...process.env, A0_LAUNCHER_SMOKE_URL: 'http://127.0.0.1:' + server.address().port + '/' }
    });
    const [code, signal] = await once(child, 'close');
    assert.equal(code, 0, 'Native Launcher failed (' + (signal || code) + ')');
    assert.equal(logins, 1, 'Expected exactly one synthetic login');
    assert.deepEqual(pages, [['/', false], ['/signed-in', true]], 'Unexpected reload or incorrect session');
    assert.deepEqual(probes, [false, false, false, true, false], 'Incomplete tab handoff or session leak');
    assert.equal(leaked, false, 'The Instance received privileged APIs');
    assert.equal(observed, true, 'The Instance never reached a usable size');
    console.log('[smoke] Both Instances kept separate sessions with no Launcher API');
  } finally {
    server.close();
    server.closeAllConnections();
  }
}

run().catch(error => {
  console.error(error);
  process.exitCode = 1;
});

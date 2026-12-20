'use strict';

// An external synthetic Instance. No launcher listener, real profile, Docker
// endpoint, credentials, update downloads or CLI installs are used by this test.
const assert = require('node:assert/strict');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const http = require('node:http');
const path = require('node:path');

async function run() {
  let pages = 0;
  let observed = false;
  let leaked = false;
  const server = http.createServer((req, res) => {
    if (req.url === '/') {
      ++pages;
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
    assert.equal(pages, 1, 'Expected one document across selection and detach/reattach');
    assert.equal(leaked, false, 'The Instance received privileged APIs');
    assert.equal(observed, true, 'The Instance never reached a usable size');
    console.log('[smoke] Instance kept its document and had no Launcher API');
  } finally {
    server.close();
    server.closeAllConnections();
  }
}

run().catch(error => {
  console.error(error);
  process.exitCode = 1;
});

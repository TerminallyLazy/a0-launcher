'use strict';

// An external synthetic Instance. No launcher listener, real profile, Docker
// endpoint, credentials, update downloads or CLI installs are used by this test.
const assert = require('node:assert/strict');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const http = require('node:http');
const path = require('node:path');

const marker = ' A0-Launcher/' + require('../package.json').version;

function identifiesBrowser(agent) {
  return typeof agent === 'string' && agent.includes('AppleWebKit/') &&
    agent.endsWith(marker) && agent.split(' A0-Launcher/').length === 2;
}

async function run() {
  const pages = [];
  const probes = [];
  let logins = 0;
  let observed = false;
  let leaked = false;
  let identified = true;
  let wordmark = false;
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
      identified &&= identifiesBrowser(req.headers['user-agent']);
      probes.push(signedIn);
      return res.end(signedIn ? 'signed-in' : 'guest');
    }
    if (req.url === '/' || req.url === '/signed-in' || req.url === '/ui/index') {
      identified &&= identifiesBrowser(req.headers['user-agent']);
      pages.push([req.url, signedIn]);
      if (req.url === '/ui/index' && !signedIn) return res.writeHead(403).end();
      res.writeHead(200, { 'Content-Type': 'text/html', 'Cache-Control': 'no-store' });
      if (req.url === '/signed-in') {
        // Agent Zero replaces its splash in place. Only the real page has an icon.
        return res.end(`<!doctype html><title>Starting</title><script>
          window.addEventListener('load', async () => {
            const html = await (await fetch('/ui/index')).text();
            document.open();
            document.write(html);
            document.close();
          });
        </script>`);
      }
      res.end([
        '<!doctype html><title>Test Instance</title>',
        signedIn ? '<link rel="icon" href="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=">' : '',
        '<p>Test Instance</p>',
        signedIn ? `
          <style>.logo-container { height: 26.25px } .logo-container span { display: block; height: 100% }</style>
          <div id="sidebar-header-panel"><div id="logo-bar"><div class="logo-container">
            <span id="a0-logo" class="logo-expanded"></span><span id="a0-logo-collapsed"></span>
          </div></div></div>
          <script>
            window.addEventListener('load', () => setTimeout(() => {
              const height = id => document.getElementById(id).getBoundingClientRect().height;
              if (Math.abs(height('a0-logo') - ${process.platform === 'darwin' ? 27 : 26.25}) < 0.1 &&
                  Math.abs(height('a0-logo-collapsed') - 26.25) < 0.1) fetch('/wordmark');
            }, 0));
          </script>` : '',
        '<script>',
        'function measure() {',
        ' if (window.dockerManagerAPI || window.launcherAPI || window.electronAPI || window.require || window.__a0Smoke) fetch("/leak");',
        ' if (innerWidth > 320 && innerHeight > 200) fetch("/visible", {headers: {"X-Test-Agent": navigator.userAgent}});',
        '}',
        'window.addEventListener("resize", measure); measure();',
        '</script>'
      ].join('\n'));
      return;
    }
    if (req.url === '/leak') leaked = true;
    if (req.url === '/wordmark' && signedIn) wordmark = true;
    if (req.url === '/visible') {
      observed = true;
      identified &&= identifiesBrowser(req.headers['x-test-agent']);
    }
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
    assert.equal(code, 0, 'Native Launcher failed (' + (signal || code) +
      ') after ' + logins + ' logins, ' + pages.length + ' page loads and ' + probes.length + ' session probes');
    assert.equal(logins, 1, 'Expected exactly one synthetic login');
    assert.deepEqual(pages, [['/', false], ['/signed-in', true], ['/ui/index', true]],
      'Unexpected splash, reload or session');
    assert.deepEqual(probes, [false, false, false, true, false], 'Incomplete tab handoff or session leak');
    assert.equal(identified, true, 'Instance must keep its browser engine and append the Launcher version once');
    assert.equal(leaked, false, 'The Instance received privileged APIs');
    assert.equal(observed, true, 'The Instance never reached a usable size');
    assert.equal(wordmark, true, 'Expanded and collapsed logo sizing after splash replacement');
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

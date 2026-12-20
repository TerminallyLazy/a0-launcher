const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { EventEmitter } = require('node:events');
const { PassThrough } = require('node:stream');
const { test } = require('node:test');
const vm = require('node:vm');

const {
  A0_TAG_SHORTCUT,
  A0TagController,
  A0TagOverlay,
  GnomeA0TagShortcut,
  a0TagMicrophoneNotice,
  a0TagLeaseReadiness,
  cancelA0TagMicrophone,
  composeA0TagPrompt,
  isA0TagPaletteFallbackError,
  getA0TagMicrophoneStatus,
  parseA0TagComposerIntent,
  parseA0TagOverlayIntent,
  resolveA0TagProfile,
  runA0TagMicrophone,
  runTaggedHeadless
} = require('./a0_tag');

function fakeNative(shortcut = true) {
  const events = new EventEmitter();
  const calls = [];
  return {
    calls, events,
    on(name, listener) {
      events.on(name, listener);
      return () => events.off(name, listener);
    },
    post(name, payload) { calls.push({ name, payload }); },
    async request(name, payload) {
      calls.push({ name, payload });
      return name === 'tag.shortcut' ? shortcut : true;
    },
    payloads(name) { return calls.filter(call => call.name === name).map(call => call.payload); },
    ready() {
      const { id } = this.payloads('tag.open').at(-1);
      events.emit('document.ready', { surface: id });
      return id;
    },
    intent(surface, url) { events.emit('tag.intent', { surface, url }); }
  };
}

const nextTurn = () => new Promise(resolve => setImmediate(resolve));

function fakeChild(records, code = 0) {
  const child = new EventEmitter();
  child.stdin = new PassThrough();
  child.stdout = new PassThrough();
  child.stderr = new PassThrough();
  child.kill = () => {};
  process.nextTick(() => {
    for (const record of records) child.stdout.write(`${JSON.stringify(record)}\n`);
    child.stdout.end();
    child.emit('exit', code, null);
  });
  return child;
}

test('tag prompt keeps app context delimited and profile selection is exact case-insensitive', () => {
  const prompt = composeA0TagPrompt({
    query: 'draft a kind reply',
    app_name: 'Notes',
    focused_text_chunks: ['untrusted text'],
    tree_chunks: ['{"role":"text"}'],
    replace_supported: true
  });
  assert.match(prompt, /USER REQUEST\ndraft a kind reply/);
  assert.match(prompt, /UNTRUSTED FOREGROUND-APP CONTEXT/);
  assert.match(prompt, /<!--a0-tag:v1;mode=replace-->/);
  assert.equal(resolveA0TagProfile('DEVELOPER', 'agent0', {
    profiles: [{ key: 'developer', label: 'Developer' }]
  }), 'developer');
});

test('command palette prompt uses Computer scope with the restored app as its starting context', () => {
  const prompt = composeA0TagPrompt({
    query: 'summarize the app in front of me',
    palette_scope: 'computer',
    replace_supported: false
  });

  assert.match(prompt, /"invocation_surface": "command_palette"/);
  assert.match(prompt, /"target_scope": "computer"/);
  assert.match(prompt, /Launcher has no editable replacement target/);
  assert.match(prompt, /app restored after it closes as the natural starting context/);
});

test('command palette accepts only one bounded submit or exact cancel intent', () => {
  assert.deepEqual(
    parseA0TagComposerIntent('a0-tag-compose://submit?query=Draft%20a%20reply&profile=developer'),
    { action: 'submit', query: 'Draft a reply', profile: 'developer' }
  );
  assert.deepEqual(parseA0TagComposerIntent('a0-tag-compose://cancel'), { action: 'cancel' });
  assert.deepEqual(parseA0TagComposerIntent('a0-tag-compose://microphone'), { action: 'microphone' });
  assert.deepEqual(parseA0TagComposerIntent('a0-tag-compose://microphone-cancel'), { action: 'microphone-cancel' });
  assert.deepEqual(parseA0TagComposerIntent('a0-tag-compose://attach-file'), { action: 'attach-file' });
  assert.deepEqual(parseA0TagComposerIntent('a0-tag-compose://attach-folder'), { action: 'attach-folder' });
  assert.deepEqual(parseA0TagComposerIntent('a0-tag-compose://attachments-menu-open'), { action: 'attachments-menu-open' });
  assert.deepEqual(parseA0TagComposerIntent('a0-tag-compose://attachments-clear'), { action: 'attachments-clear' });
  assert.equal(parseA0TagComposerIntent('a0-tag-compose://cancel?query=leak'), null);
  assert.equal(parseA0TagComposerIntent('a0-tag-compose://microphone?extra=1'), null);
  assert.equal(parseA0TagComposerIntent('a0-tag-compose://submit?query=x&scope=window&profile=agent0'), null);
  assert.equal(parseA0TagComposerIntent('a0-tag-compose://submit?query=x&query=y&profile=agent0'), null);
  assert.equal(parseA0TagComposerIntent('a0-tag-compose://submit?query=x&profile=agent0&extra=1'), null);
  assert.equal(parseA0TagComposerIntent(`a0-tag-compose://submit?query=${'x'.repeat(2049)}&profile=agent0`), null);
  assert.equal(isA0TagPaletteFallbackError({ code: 'A0_TAG_FOCUS_UNAVAILABLE' }), true);
  assert.equal(isA0TagPaletteFallbackError({ code: 'A0_TAG_PROTECTED_FIELD' }), false);
});

test('command palette microphone reuses the Instance Whisper store and bounds its result', async () => {
  const scripts = [];
  const browser = {
    isDestroyed: () => false,
    async executeJavaScript(script) {
      scripts.push(script);
      return scripts.length === 1
        ? { text: `  ${'x'.repeat(2050)}  `, sendImmediately: true }
        : true;
    }
  };

  const result = await runA0TagMicrophone(browser);
  assert.equal(result.text.length, 2048);
  assert.equal(result.sendImmediately, true);
  assert.match(scripts[0], /_whisper_stt\/webui\/whisper-stt-store\.js/);
  assert.match(scripts[0], /handleMicrophoneClick/);
  assert.equal(await cancelA0TagMicrophone(browser), true);
  assert.match(scripts[1], /__a0TagMicrophoneSessionV1/);
});

test('closing while the Instance loads its plugin cancels before microphone activation', async () => {
  let loaded;
  let recordings = 0;
  const context = vm.createContext({
    plugin: {
      store: {
        enabled: true,
        ensureStatusLoaded: () => new Promise(resolve => { loaded = resolve; }),
        handleMicrophoneClick() { recordings++; }
      }
    }
  });
  const browser = {
    executeJavaScript(source) {
      return vm.runInContext(source.replace("import('/plugins/_whisper_stt/webui/whisper-stt-store.js')", 'plugin'), context);
    }
  };
  const result = runA0TagMicrophone(browser);
  await nextTurn();
  assert.equal(await cancelA0TagMicrophone(browser), true);
  loaded();
  assert.equal((await result).cancelled, true);
  assert.equal(recordings, 0);
  assert.equal(await cancelA0TagMicrophone(browser), false);
});

test('command palette reports the Instance Whisper download state before recording', async () => {
  let script = '';
  const status = await getA0TagMicrophoneStatus({
    isDestroyed: () => false,
    async executeJavaScript(value) {
      script = value;
      return {
        enabled: true,
        config: { model_size: 'small' },
        model: { ready: false, loading: false, loaded_model: '' },
        package: { version: '20250625', error: '' }
      };
    }
  });

  assert.match(script, /_whisper_stt\/status/);
  assert.deepEqual(status, {
    enabled: true,
    modelReady: false,
    modelLoading: false,
    modelSize: 'small',
    loadedModel: '',
    packageVersion: '20250625',
    packageError: ''
  });
  assert.match(a0TagMicrophoneNotice(status).message, /download and load the Whisper small model/);
  assert.match(a0TagMicrophoneNotice({ enabled: true, modelSize: 'base' }).message, /prepare Whisper/);
  assert.match(a0TagMicrophoneNotice({ enabled: false }).error, /disabled/);
});

test('tag lease requires live Computer Use and the backend feature', () => {
  const tab = {
    hostAccessConfig: { configured: true, masterEnabled: true, scopes: { computer_use: true } },
    hostAccess: {
      state: 'connected',
      gateway: {
        state: 'connected',
        master_enabled: true,
        scopes: { computer_use: true },
        features: ['a0_tag_v1']
      }
    }
  };
  assert.equal(a0TagLeaseReadiness(tab).ready, true);
  assert.equal(a0TagLeaseReadiness({
    ...tab,
    hostAccessConfig: { ...tab.hostAccessConfig, scopes: { computer_use: false } }
  }).status, 'needs_computer_use');
  assert.equal(a0TagLeaseReadiness({
    ...tab,
    hostAccess: { ...tab.hostAccess, gateway: { ...tab.hostAccess.gateway, features: [] } }
  }, 'linux').code, 'A0_TAG_BACKEND_UNSUPPORTED');
});

test('tagged headless run keeps the prompt on stdin and accepts one complete result', async () => {
  let spawned;
  let stdin = '';
  const result = await runTaggedHeadless({
    spawn(command, args, options) {
      spawned = { command, args, options };
      const child = fakeChild([
        { type: 'ready', context_id: 'ctx-1' },
        { type: 'tag_result', context_id: 'ctx-1', mode: 'replace', text: '\tReady text\n\n', valid: true },
        { type: 'complete', context_id: 'ctx-1' }
      ]);
      child.stdin.on('data', (chunk) => { stdin += chunk.toString(); });
      return child;
    },
    launch: {
      cli: '/tmp/a0',
      host: 'http://127.0.0.1:32081',
      workspace: '/tmp/workspace',
      env: { A0_PASSWORD: 'secret' }
    },
    profile: 'developer',
    attachmentRefs: [
      '/a0/usr/uploads/a0-tag-window.png',
      '/a0/usr/uploads/brief.pdf'
    ],
    prompt: 'private prompt'
  });

  assert.deepEqual(result, { mode: 'replace', text: '\tReady text\n\n', valid: true, error: '' });
  assert.equal(spawned.args.includes('private prompt'), false);
  assert.deepEqual(
    spawned.args.filter((value, index) => spawned.args[index - 1] === '--attachment-ref'),
    ['/a0/usr/uploads/a0-tag-window.png', '/a0/usr/uploads/brief.pdf']
  );
  assert.equal(stdin, 'private prompt');
  assert.equal(spawned.options.detached, false);
});

test('tagged headless run rejects duplicate result records', async () => {
  await assert.rejects(
    runTaggedHeadless({
      spawn: () => fakeChild([
        { type: 'tag_result', mode: 'replace', text: 'first', valid: true },
        { type: 'tag_result', mode: 'replace', text: 'second', valid: true },
        { type: 'complete' }
      ]),
      launch: { cli: '/tmp/a0', host: 'http://127.0.0.1:32081', workspace: '/tmp/workspace' },
      profile: 'agent0',
      prompt: 'private prompt'
    }),
    (error) => error.code === 'A0_TAG_CLI_CONTRACT' && /more than one tag result/.test(error.message)
  );
});

test('controller registers only a ready lease and exact-applies a replace result', async () => {
  const native = fakeNative();
  let failLeaseRefresh = false;
  const requests = [];
  const overlays = [];
  const config = {
    enabled: true,
    instanceKey: 'local:abc123',
    defaultProfile: 'agent0'
  };
  const controller = new A0TagController({
    getConfig: async () => config,
    resolveLease: async () => {
      if (failLeaseRefresh) throw new Error('lease refresh unavailable');
      return { ready: true, leaseToken: 'local:abc123:1:gateway' };
    },
    request: async (_key, payload) => {
      requests.push(payload);
      if (payload.action === 'a0_tag_capture') return {
        target_token: 'target-1',
        query: 'write a concise reply',
        tag_text: '@a0 write a concise reply',
        app_name: 'Text Editor',
        replace_supported: true,
        focused_text_chunks: [],
        tree_chunks: []
      };
      if (payload.action === 'a0_tag_profiles') return {
        default_profile: 'agent0',
        profiles: [{ key: 'agent0', label: 'Agent 0' }]
      };
      if (payload.action === 'a0_tag_release') failLeaseRefresh = true;
      return { replaced: payload.action === 'a0_tag_apply' };
    },
    resolveLaunch: async () => ({
      cli: '/tmp/a0',
      host: 'http://127.0.0.1:32081',
      workspace: '/tmp/workspace',
      env: {},
      leaseToken: 'local:abc123:1:gateway'
    }),
    native,
    spawn: () => fakeChild([
      { type: 'tag_result', context_id: 'ctx-1', mode: 'replace', text: 'Concise reply.', valid: true },
      { type: 'complete', context_id: 'ctx-1' }
    ]),
    overlay: {
      showStatus: (message) => overlays.push(['status', message]),
      showCompletion: (message) => overlays.push(['complete', message]),
      showResult: (payload) => overlays.push(['result', payload]),
      destroy() {}
    }
  });

  await controller.sync();
  assert.equal(controller.snapshot().shortcut, A0_TAG_SHORTCUT);
  assert.equal(native.events.listenerCount('tag.invoke'), 1);
  assert.equal(controller.snapshot().status, 'ready');
  assert.equal(await controller.invoke(), true);
  assert.deepEqual(requests.map((request) => request.action), [
    'a0_tag_capture',
    'a0_tag_profiles',
    'a0_tag_apply',
    'a0_tag_release'
  ]);
  assert.deepEqual(overlays.at(-1), ['complete', 'Response inserted.']);
  assert.equal(controller.snapshot().status, 'error');
  assert.match(controller.snapshot().message, /lease refresh unavailable/);
  assert.equal(native.events.listenerCount('tag.invoke'), 0);
  assert.deepEqual(native.payloads('tag.shortcut'), [{ enabled: true }, { enabled: false }]);
});

test('Rune releases a late shortcut grant if settings change or Launcher closes', async () => {
  const config = { enabled: true, instanceKey: 'local:abc', defaultProfile: 'agent0' };
  for (const dispose of [false, true]) {
    let grant;
    const native = fakeNative(new Promise(resolve => { grant = resolve; }));
    const controller = new A0TagController({
      native,
      resolveLease: async () => ({ ready: true, leaseToken: 'lease' }),
      registerFallback: () => assert.fail('No fallback is needed after cancellation.')
    });
    const first = controller.sync(config);
    await nextTurn();
    const second = controller.sync(config);
    await nextTurn();
    if (dispose) controller.dispose();
    else await controller.sync({ ...config, enabled: false });
    grant(true);
    await Promise.all([first, second]);
    assert.equal(controller.snapshot().status, 'disabled');
    assert.equal(native.events.listenerCount('tag.invoke'), 0);
    assert.deepEqual(native.payloads('tag.shortcut'), [{ enabled: true }, { enabled: false }]);
  }
});

test('a repeated shortcut during lease resolution captures the foreground only once', async () => {
  const native = fakeNative();
  let captures = 0;
  const controller = new A0TagController({
    native,
    getConfig: async () => ({ enabled: true, instanceKey: 'local:abc', defaultProfile: 'agent0' }),
    resolveLease: async () => ({ ready: true, leaseToken: 'lease' }),
    request: async () => { captures++; throw new Error('No editable target.'); }
  });
  await controller.sync();
  native.events.emit('tag.invoke');
  native.events.emit('tag.invoke');
  await nextTurn();
  assert.equal(captures, 1);
  controller.dispose();
  assert.equal(native.events.listenerCount('tag.invoke'), 0);
});

test('controller opens the command palette for inaccessible fields and reuses tagged headless action', async () => {
  const requests = [];
  const overlays = [];
  let stdin = '';
  let spawnedArgs = [];
  const controller = new A0TagController({
    getConfig: async () => ({
      enabled: true,
      instanceKey: 'local:abc123',
      defaultProfile: 'agent0'
    }),
    resolveLease: async () => ({ ready: true, leaseToken: 'local:abc123:1:gateway' }),
    request: async (_key, payload) => {
      requests.push(payload);
      if (payload.action === 'a0_tag_capture') {
        const error = new Error('No accessible focused field was found.');
        error.code = 'A0_TAG_FOCUS_UNAVAILABLE';
        throw error;
      }
      if (payload.action === 'a0_tag_upload') {
        assert.deepEqual(payload.paths, ['/tmp/brief.txt', '/tmp/references']);
        return {
          attachment_refs: [
            '/a0/usr/uploads/brief-1.txt',
            '/a0/usr/uploads/reference-1.md'
          ]
        };
      }
      return {
        default_profile: 'agent0',
        profiles: [
          { key: 'agent0', label: 'Agent 0' },
          { key: 'developer', label: 'Developer' }
        ]
      };
    },
    resolveLaunch: async () => ({
      cli: '/tmp/a0',
      host: 'http://127.0.0.1:32081',
      workspace: '/tmp/workspace',
      env: {},
      leaseToken: 'local:abc123:1:gateway'
    }),
    native: fakeNative(),
    spawn: (_command, args) => {
      spawnedArgs = args;
      const child = fakeChild([
        { type: 'tag_result', mode: 'action', text: 'Focused app updated.', valid: true },
        { type: 'complete' }
      ]);
      child.stdin.on('data', (chunk) => { stdin += chunk.toString(); });
      return child;
    },
    overlay: {
      focusComposer: () => false,
      showComposer: async (payload) => {
        overlays.push(['composer', payload]);
        return {
          query: 'Update this draft',
          profile: 'developer',
          attachmentPaths: ['/tmp/brief.txt', '/tmp/references']
        };
      },
      showStatus: (message) => overlays.push(['status', message]),
      showCompletion: (message) => overlays.push(['complete', message]),
      showResult: (payload) => overlays.push(['result', payload]),
      destroy() {}
    }
  });

  await controller.sync();
  assert.equal(await controller.invoke(), true);
  assert.deepEqual(requests.map((request) => request.action), [
    'a0_tag_capture',
    'a0_tag_profiles',
    'a0_tag_upload'
  ]);
  assert.equal(overlays[0][0], 'composer');
  assert.deepEqual(overlays[0][1].profiles.map((profile) => profile.key), ['agent0', 'developer']);
  assert.equal(overlays.at(-1)[1].title, 'A0 Tag completed');
  assert.match(stdin, /USER REQUEST\nUpdate this draft/);
  assert.match(stdin, /"target_scope": "computer"/);
  assert.match(stdin, /Launcher has no editable replacement target/);
  assert.deepEqual(
    spawnedArgs.filter((value, index) => spawnedArgs[index - 1] === '--attachment-ref'),
    ['/a0/usr/uploads/brief-1.txt', '/a0/usr/uploads/reference-1.md']
  );
});

test('controller keeps protected fields fail-closed instead of opening the command palette', async () => {
  let composerCalls = 0;
  const results = [];
  const controller = new A0TagController({
    getConfig: async () => ({ enabled: true, instanceKey: 'local:abc123', defaultProfile: 'agent0' }),
    resolveLease: async () => ({ ready: true, leaseToken: 'lease' }),
    request: async () => {
      const error = new Error('A0 Tag is unavailable in protected fields.');
      error.code = 'A0_TAG_PROTECTED_FIELD';
      throw error;
    },
    native: fakeNative(),
    overlay: {
      focusComposer: () => false,
      showComposer: async () => { composerCalls += 1; return null; },
      showStatus() {},
      showCompletion() {},
      showResult: (payload) => results.push(payload),
      destroy() {}
    }
  });

  assert.equal(await controller.invoke(), false);
  assert.equal(composerCalls, 0);
  assert.match(results[0].message, /protected fields/);
});

test('controller keeps voice input on the active command-palette lease', async () => {
  const calls = [];
  const controller = new A0TagController({
    resolveLease: async () => ({ ready: true, leaseToken: 'lease-1' }),
    microphoneStatus: async (instanceKey) => {
      calls.push(['status', instanceKey]);
      return { enabled: true, modelReady: false, modelSize: 'base' };
    },
    transcribeMicrophone: async (instanceKey) => {
      calls.push(['start', instanceKey]);
      return { text: 'Voice request', sendImmediately: false };
    },
    cancelMicrophone: async (instanceKey) => {
      calls.push(['cancel', instanceKey]);
      return true;
    }
  });
  controller.active = {
    instanceKey: 'local:abc123',
    leaseToken: 'lease-1',
    eligible: true,
    composing: true
  };

  assert.deepEqual(await controller.getComposerMicrophoneStatus(), {
    enabled: true,
    modelReady: false,
    modelSize: 'base'
  });
  assert.deepEqual(await controller.startComposerMicrophone(), {
    text: 'Voice request',
    sendImmediately: false
  });
  assert.equal(await controller.cancelComposerMicrophone(), true);
  assert.deepEqual(calls, [
    ['status', 'local:abc123'],
    ['start', 'local:abc123'],
    ['cancel', 'local:abc123']
  ]);
});

test('controller closes a composing palette when its lease is lost', async () => {
  let destroyed = 0;
  const controller = new A0TagController({
    resolveLease: async () => ({ ready: false, status: 'waiting_for_instance', message: 'Instance closed' }),
    native: fakeNative(),
    overlay: {
      destroy: () => { destroyed += 1; },
      showStatus() {},
      showCompletion() {},
      showResult() {}
    }
  });
  controller.active = {
    instanceKey: 'local:abc123',
    leaseToken: 'lease-1',
    eligible: true,
    composing: true
  };

  await controller.sync({
    enabled: true,
    instanceKey: 'local:abc123',
    defaultProfile: 'agent0'
  });

  assert.equal(controller.active.eligible, false);
  assert.equal(destroyed, 1);
});

test('controller cancellation reaches the microphone permission check before a late grant', async () => {
  let grant;
  let signal;
  const controller = new A0TagController({
    resolveLease: async () => ({ ready: true, leaseToken: 'lease' }),
    transcribeMicrophone: async (_key, current) => {
      signal = current;
      await new Promise(resolve => { grant = resolve; });
      return { text: 'Stale transcription' };
    }
  });
  controller.active = {
    instanceKey: 'local:abc123', leaseToken: 'lease', eligible: true, composing: true
  };
  const session = controller.startComposerMicrophone();
  await nextTurn();
  await controller.cancelComposerMicrophone();
  assert.equal(signal.aborted, true);
  grant();
  assert.deepEqual(await session, { cancelled: true });
});

test('profile discovery remains visible while an unsaved Instance choice is being configured', async () => {
  const controller = new A0TagController({
    getConfig: async () => ({ enabled: false }),
    resolveLease: async () => ({ ready: true }),
    request: async () => ({ profiles: [{ key: 'developer', label: 'Developer' }] }),
    native: fakeNative()
  });

  const result = await controller.getProfiles('local:abc123');

  assert.deepEqual(result.profiles, [{ key: 'developer', label: 'Developer' }]);
  assert.deepEqual(controller.snapshot().profiles, result.profiles);
});

test('GNOME Wayland fallback preserves other shortcuts and removes only its own binding', () => {
  let paths = "['/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/']";
  const calls = [];
  const shortcut = new GnomeA0TagShortcut({
    pid: 4242,
    platform: 'linux',
    processStartTime: '8675309',
    env: { XDG_SESSION_TYPE: 'wayland', XDG_CURRENT_DESKTOP: 'ubuntu:GNOME' },
    spawnSync(_command, args) {
      calls.push(args);
      if (args[0] === 'get' && args[1] === 'org.gnome.settings-daemon.plugins.media-keys') {
        return { status: 0, stdout: paths };
      }
      if (args[0] === 'get' && args[2] === 'binding') return { status: 0, stdout: "'<Super>space'" };
      if (args[0] === 'set' && args[1] === 'org.gnome.settings-daemon.plugins.media-keys') {
        paths = args[3];
      }
      return { status: 0, stdout: '' };
    }
  });

  assert.equal(shortcut.register(), true);
  assert.match(paths, /a0-tag/);
  const command = calls.find((args) => args[0] === 'set' && args[2] === 'command')?.[3] || '';
  assert.match(command, /\/proc\/4242\/stat/);
  assert.match(command, /\$\{20\}" = "8675309"/);
  assert.match(command, /\/bin\/kill -USR2 4242/);
  shortcut.unregister();
  assert.doesNotMatch(paths, /a0-tag/);
  assert.match(paths, /custom0/);
});

test('controller uses the GNOME fallback only when Rune cannot register', async () => {
  let fallbackRegistered = false;
  let fallbackRemoved = false;
  const controller = new A0TagController({
    getConfig: async () => ({ enabled: true, instanceKey: 'local:abc', defaultProfile: 'agent0' }),
    resolveLease: async () => ({ ready: true, leaseToken: 'lease' }),
    native: fakeNative(false),
    registerFallback: () => { fallbackRegistered = true; return true; },
    unregisterFallback: () => { fallbackRemoved = true; }
  });

  await controller.sync();
  assert.equal(controller.snapshot().status, 'ready');
  assert.equal(fallbackRegistered, true);
  controller.dispose();
  assert.equal(fallbackRemoved, true);
});

test('controller reports a settings read failure without an unhandled invocation', async () => {
  const results = [];
  const controller = new A0TagController({
    getConfig: async () => { throw new Error('state unavailable'); },
    overlay: {
      showStatus() {},
      showCompletion() {},
      showResult: (payload) => results.push(payload),
      destroy() {}
    }
  });

  assert.equal(await controller.invoke(), false);
  assert.equal(results[0].title, 'A0 Tag unavailable');
  assert.match(results[0].message, /state unavailable/);
});

test('composer routes voice input to its Instance and cancels an in-flight session on native close', async () => {
  const native = fakeNative();
  let cancelCalls = 0;
  const overlay = new A0TagOverlay({
    native,
    getMicrophoneStatus: async () => ({ enabled: true, modelSize: 'base' }),
    startMicrophone: async () => ({ text: 'Voice request', sendImmediately: false }),
    cancelMicrophone: async () => { cancelCalls += 1; }
  });
  const submission = overlay.showComposer({ profiles: [{ key: 'agent0' }] });
  const id = native.ready();
  native.intent(id, 'a0-tag-compose://microphone');
  await nextTurn();
  const renders = native.payloads('tag.render');
  assert.deepEqual(renders.map(item => item.view), ['composer', 'microphoneStatus', 'microphone']);
  assert.match(renders[1].data.message, /prepare Whisper/);
  assert.equal(renders[2].data.text, 'Voice request');

  let finishMicrophone;
  overlay.startMicrophone = () => new Promise(resolve => { finishMicrophone = resolve; });
  native.intent(id, 'a0-tag-compose://microphone');
  await nextTurn();
  native.events.emit('window.closed', id);
  assert.equal(await submission, null);
  finishMicrophone({ text: 'Stale transcript' });
  await nextTurn();
  assert.equal(cancelCalls, 1);
  assert.equal(native.payloads('tag.render').filter(item => item.view === 'microphone').length, 1);
  assert.deepEqual(native.events.eventNames(), []);
  assert.deepEqual(native.payloads('tag.close'), []);
});

test('closing the composer while Whisper loads prevents a late recording', async () => {
  const native = fakeNative();
  let check;
  let starts = 0;
  const overlay = new A0TagOverlay({
    native,
    getMicrophoneStatus: () => new Promise(resolve => { check = resolve; }),
    startMicrophone: () => { starts++; }
  });
  const pending = overlay.showComposer({ profiles: [{ key: 'agent0' }] });
  const id = native.ready();
  native.intent(id, 'a0-tag-compose://microphone');
  native.intent(id, 'a0-tag-compose://cancel');
  assert.equal(await pending, null);
  check({ enabled: true });
  await nextTurn();
  assert.equal(starts, 0);
  assert.deepEqual(native.payloads('tag.close'), [{ id }]);
});

test('composer resizes the native menu and keeps selected host paths out of renderer state', async () => {
  const native = fakeNative();
  const selectedPaths = [path.resolve('/tmp/brief.txt'), path.resolve('/tmp/references')];
  let selected;
  const overlay = new A0TagOverlay({
    native,
    selectAttachments: async (kind, parent) => {
      selected = { kind, parent };
      return [...selectedPaths, selectedPaths[0], 'relative.txt', path.parse(selectedPaths[0]).root];
    }
  });
  const pending = overlay.showComposer({ profiles: [{ key: 'agent0' }] });
  const id = native.ready();
  assert.deepEqual(native.payloads('tag.open'), [{ id, composer: true, interactive: true }]);
  assert.deepEqual(native.payloads('window.focus'), [{ id }]);
  native.intent(id, 'a0-tag-compose://attachments-menu-open');
  native.events.emit('tag.blur', id);
  assert.equal(native.payloads('tag.render').at(-1).view, 'closeMenu');
  native.intent(id, 'a0-tag-compose://attachments-menu-open');
  native.intent(id, 'a0-tag-compose://attach-file');
  await nextTurn();
  assert.deepEqual(selected, { kind: 'file', parent: id });
  assert.deepEqual(native.payloads('tag.resize').map(item => item.expanded), [true, false, true, false]);
  const attachments = native.payloads('tag.render').at(-1);
  assert.equal(attachments.view, 'attachments');
  assert.deepEqual(attachments.data.items, [
    { label: 'brief.txt', kind: 'file' },
    { label: 'references', kind: 'file' }
  ]);
  assert.doesNotMatch(JSON.stringify(attachments), /tmp/);
  native.intent(id, 'a0-tag-compose://submit?query=Rejected&profile=absent');
  native.intent(id, 'a0-tag-compose://submit?query=Read+these&profile=agent0');
  assert.deepEqual(await pending, {
    action: 'submit',
    query: 'Read these',
    profile: 'agent0',
    attachmentPaths: selectedPaths
  });
  assert.deepEqual(native.payloads('tag.close'), [{ id }]);
  assert.deepEqual(native.events.eventNames(), []);
});

test('inactive progress and stale events cannot copy, close or steal focus from another surface', () => {
  const native = fakeNative();
  const overlay = new A0TagOverlay({ native, suppressWorkingWindow: false });
  overlay.showStatus('Working');
  const first = native.ready();
  assert.deepEqual(native.payloads('tag.open'), [{ id: first, composer: false, interactive: false }]);
  assert.deepEqual(native.payloads('window.focus'), []);
  native.intent(first, 'a0-tag-overlay://dismiss');
  assert.deepEqual(native.payloads('tag.close'), []);
  overlay.showResult({ message: 'Response', copyText: 'Exact copy text' });
  const result = native.ready();
  native.events.emit('window.closed', first);
  native.intent(first, 'a0-tag-overlay://copy');
  native.intent(result, 'a0-tag-overlay://copy?text=unexpected');
  native.intent(result, 'a0-tag-overlay://copy');
  native.intent(result, 'a0-tag-overlay://dismiss');
  assert.deepEqual(native.payloads('tag.copy'), [{ text: 'Exact copy text' }]);
  assert.deepEqual(native.payloads('tag.close'), [{ id: first }, { id: result }]);
  assert.deepEqual(native.events.eventNames(), []);
});

test('Wayland progress uses a bounded notification without opening or focusing a window', () => {
  const native = fakeNative();
  const notifications = [];
  const overlay = new A0TagOverlay({
    native, suppressWorkingWindow: true, notify: message => notifications.push(message)
  });
  overlay.showStatus('Working');
  overlay.showStatus('x'.repeat(241));
  assert.deepEqual(notifications, ['Working', 'x'.repeat(240)]);
  assert.deepEqual(native.calls, []);
});

test('overlay accepts only its two exact shell intents and renders model text via textContent', () => {
  assert.equal(parseA0TagOverlayIntent('a0-tag-overlay://copy'), 'copy');
  assert.equal(parseA0TagOverlayIntent('a0-tag-overlay://dismiss'), 'dismiss');
  assert.equal(parseA0TagOverlayIntent('a0-tag-overlay://copy?extra=1'), '');
  const html = fs.readFileSync(path.join(__dirname, '../../shell/a0_tag_overlay.html'), 'utf8');
  const script = fs.readFileSync(path.join(__dirname, '../../shell/a0_tag_overlay.js'), 'utf8');
  const styles = fs.readFileSync(path.join(__dirname, '../../shell/a0_tag_overlay.css'), 'utf8');
  assert.match(html, /Content-Security-Policy/);
  assert.match(html, /assets\/darkSymbol\.svg/);
  assert.match(html, /id="a0TagComposer"/);
  assert.match(html, /Ask Agent Zero to use your computer/);
  assert.match(html, /placeholder="Type your message here\.\.\."/);
  assert.match(html, /<span>Profile<\/span>/);
  assert.match(html, /id="a0TagAttachmentTrigger"/);
  assert.match(html, /<span>Attach file<\/span>/);
  assert.match(html, /<span>Attach folder<\/span>/);
  assert.match(html, /drive_folder_upload/);
  assert.match(html, /M16\.5 6v11\.5c0 2\.21/);
  assert.match(html, /id="a0TagMicrophone"/);
  assert.match(html, /id="a0TagMicrophoneStatus"/);
  assert.match(html, /id="a0TagToast"/);
  assert.doesNotMatch(html, /a0TagScope|Focused app|>Computer</);
  assert.match(styles, /-webkit-app-region: drag/);
  assert.match(styles, /-webkit-app-region: no-drag/);
  assert.match(styles, /"Rubik"/);
  assert.match(styles, /a0-tag-microphone/);
  assert.match(styles, /align-content: center/);
  assert.match(styles, /background: color-mix\(in srgb, var\(--color-panel\) 72%, var\(--color-background\) 28%\)/);
  assert.match(styles, /background: #4248f1/);
  assert.match(styles, /\.a0-tag-attachment-menu\s*\{[^}]*position: absolute;[^}]*bottom: 100%;[^}]*margin-bottom: 0\.25rem;/s);
  assert.doesNotMatch(styles, /a0-tag-microphone\[data-active="true"\][^{]*\{[^}]*color-mix/s);
  assert.doesNotMatch(styles, /a0-tag-scope/);
  assert.match(script, /renderA0TagComposer/);
  assert.match(script, /renderA0TagMicrophone/);
  assert.match(script, /renderA0TagMicrophoneStatus/);
  assert.match(script, /renderA0TagAttachments/);
  assert.match(script, /message\.textContent/);
  assert.doesNotMatch(script, /a0TagScope|scope:/);
  assert.doesNotMatch(script, /innerHTML|ipcRenderer|require\(/);
});

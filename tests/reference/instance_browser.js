'use strict';

// Instance pages never receive the Launcher's renderer bridge. This module
// talks to their native WebViews over the worker's private stdio connection.
const { EventEmitter } = require('node:events');
const { randomBytes } = require('node:crypto');
const http = require('node:http');
const https = require('node:https');
const {
  instanceLoginRedirectSucceeded,
  instanceTabLoginRecoveryTarget,
  isAllowedInstanceTabNavigationUrl,
  normalizeHttpUrl,
  normalizeInstanceFavicon,
  webUiLoginRequestForTarget
} = require('./instance_tabs');
const { version } = require('../../package.json');

const LOAD_TIMEOUT_MS = 30_000;
const LOGIN_TIMEOUT_MS = 15_000;
// Give Agent Zero's five-minute Whisper timeout time to report its result.
const PAGE_TASK_TIMEOUT_MS = 315_000;

function loginCookies(target, credentials, signal) {
  const login = webUiLoginRequestForTarget(target, credentials);
  if (!login || signal.aborted) return Promise.resolve([]);
  // One POST, no redirect following. Only the response cookies go to the
  // native cookie store. Credentials never enter a URL or an injected script.
  return new Promise(resolve => {
    const client = login.url.startsWith('https:') ? https : http;
    const request = client.request(login.url, {
      method: 'POST',
      agent: false,
      signal,
      rejectUnauthorized: true,
      headers: {
        'User-Agent': 'A0-Launcher/' + version,
        'Content-Type': 'application/x-www-form-urlencoded',
        'Content-Length': Buffer.byteLength(login.body)
      }
    });
    const timer = setTimeout(() => request.destroy(new Error('Login timed out.')), LOGIN_TIMEOUT_MS);
    request.once('error', () => {
      clearTimeout(timer);
      resolve([]);
    });
    request.once('response', response => {
      clearTimeout(timer);
      let cookies = [];
      try {
        const { statusCode, headers } = response;
        if (headers.location &&
            instanceLoginRedirectSucceeded(target, statusCode, new URL(headers.location, login.url).href)) {
          cookies = (headers['set-cookie'] || []).slice(0, 16)
            .filter(value => value.length <= 8192 && !/[\r\n\0]/.test(value));
        }
      } catch {
        // A malformed response leaves interactive sign-in available.
      }
      response.destroy();
      resolve(cookies);
    });
    request.end(login.body);
  });
}

function closedError() {
  return new Error('The Instance tab was closed.');
}

// Use one transport subscription regardless of the number of open tabs.
const dispatchers = new WeakMap();

function subscribe(native, id, handler) {
  let dispatcher = dispatchers.get(native);
  if (!dispatcher) {
    const handlers = new Map();
    const unsubscribe = native.on('instance.event', event => handlers.get(event?.id)?.(event));
    dispatcher = { handlers, unsubscribe };
    dispatchers.set(native, dispatcher);
  }
  if (dispatcher.handlers.has(id)) throw new Error('Duplicate Instance tab.');
  dispatcher.handlers.set(id, handler);
  return () => {
    dispatcher.handlers.delete(id);
    if (!dispatcher.handlers.size) {
      dispatcher.unsubscribe();
      dispatchers.delete(native);
    }
  };
}

class InstanceBrowser extends EventEmitter {
  #native;
  #target;
  #getCredentials;
  #unsubscribe;
  #abort = new AbortController();
  #created = false;
  #url;
  #load;
  #loadTimer;
  #navigation = 0;
  #loginAttempted = false;
  #zoom = 0;
  #shortcutLimit;
  #tasks = new Map();

  constructor(id, target, getCredentials, native = require('./native')) {
    super();
    if (!id || !isAllowedInstanceTabNavigationUrl(target, target?.url)) {
      throw new Error('Invalid Instance target.');
    }
    this.id = id;
    this.#native = native;
    this.#url = normalizeHttpUrl(target.url);
    this.#target = {
      kind: target.kind,
      containerId: target.containerId || '',
      instanceId: target.instanceId || '',
      url: this.#url
    };
    this.#getCredentials = getCredentials;
    this.#unsubscribe = subscribe(native, id, event => this.#receive(event));
  }

  getURL() { return this.#url; }
  isDestroyed() { return this.#abort.signal.aborted; }

  async #authenticate(target, credentials) {
    try {
      if (credentials === undefined) credentials = await this.#getCredentials?.(target);
      if (!credentials || this.isDestroyed()) return [];
      this.#loginAttempted = true;
      return await loginCookies(target, credentials, this.#abort.signal);
    } catch {
      return [];
    }
  }

  async open(target = this.#target, credentials) {
    if (this.#created) throw new Error('The Instance tab is already open.');
    return this.#start(target, credentials, true);
  }

  async navigate(target, credentials) {
    if (!this.#created) throw new Error('The Instance tab is unavailable.');
    return this.#start(target, credentials, false);
  }

  async #start(target, credentials, create) {
    if (this.isDestroyed()) throw closedError();
    if (target?.kind !== this.#target.kind
      || (target.containerId || '') !== this.#target.containerId
      || (target.instanceId || '') !== this.#target.instanceId
      || !isAllowedInstanceTabNavigationUrl(this.#target, target.url)) {
      throw new Error('The Instance target changed.');
    }
    if (this.#load) return this.#load.promise;
    const url = normalizeHttpUrl(target.url);
    if (!create && url === this.#url && new URL(url).pathname !== '/login') return;
    if (!create && url.split('#')[0] === this.#url.split('#')[0] && url !== this.#url) {
      // A same-document anchor need not generate a native page-load event.
      await this.#command('navigate', { url });
      this.#url = url;
      return;
    }
    const generation = ++this.#navigation;
    const cookies = await this.#authenticate({ ...this.#target, url }, credentials);
    if (this.isDestroyed()) throw closedError();
    if (generation !== this.#navigation) throw new Error('Instance navigation changed.');
    this.#created = true;
    const ready = new Promise((resolve, reject) => { this.#load = { resolve, reject }; });
    this.#load.promise = ready;
    // Rune may have to wait for the Launcher window to become visible before mounting.
    if (!create) this.#watchLoad();
    const request = create
      ? this.#native.request('instance.create', {
          id: this.id, url, cookies, version, eventKey: randomBytes(16).toString('hex')
        })
      : this.#command('navigate', { url, cookies });
    request.then(() => {
      if (create && this.#load?.promise === ready && !this.#loadTimer) this.#watchLoad();
    }, () => {
      if (this.#load?.promise === ready) this.#failed();
    });
    return ready;
  }

  #watchLoad() {
    clearTimeout(this.#loadTimer);
    this.#loadTimer = setTimeout(() => this.#failed(), LOAD_TIMEOUT_MS);
  }

  #settleLoad(error) {
    clearTimeout(this.#loadTimer);
    this.#loadTimer = undefined;
    const load = this.#load;
    if (!load) return;
    this.#load = null;
    if (error) load.reject(error);
    else load.resolve();
  }

  #failed() {
    this.#settleLoad(new Error('Could not load the Instance. Check its address and certificate.'));
    this.emit('event', { id: this.id, type: 'failed' });
  }

  async #loaded(url) {
    const previous = this.#url;
    this.#url = url;
    const recovery = instanceTabLoginRecoveryTarget({ ...this.#target, url: previous }, url);
    if (!recovery) {
      this.#loginAttempted = false;
    } else if (!this.#loginAttempted) {
      // A restart invalidates the browser session. Attempt one fresh sign-in
      // against the original origin, even if the page keeps showing /login.
      this.#loginAttempted = true;
      const generation = this.#navigation;
      const cookies = await this.#authenticate(recovery);
      if (this.isDestroyed() || generation !== this.#navigation) return;
      if (cookies.length) {
        await this.#command('navigate', { url: recovery.url, cookies });
        return;
      }
    }
    // A fresh or restored document has its own shortcut observer.
    this.#shortcutLimit = undefined;
    this.#settleLoad();
    this.emit('event', { id: this.id, type: 'loaded', url });
  }

  #receive(event) {
    if (this.isDestroyed()) return;
    const { type } = event;
    const url = normalizeHttpUrl(event.url);
    const sameOrigin = isAllowedInstanceTabNavigationUrl(this.#target, url);
    switch (type) {
      case 'loading':
        if (!sameOrigin) return;
        // Page links and reloads start their own loads. The first load can precede the create reply.
        if (!this.#load || !this.#loadTimer) this.#watchLoad();
        this.#navigation++;
        this.#cancelTasks(new Error('Instance navigation changed.'));
        this.emit('event', { id: this.id, type, url });
        break;
      case 'loaded':
        if (!sameOrigin) return;
        void this.#loaded(url).catch(() => { if (!this.isDestroyed()) this.#failed(); });
        break;
      case 'failed':
        this.#failed();
        break;
      case 'destroyed':
        this.close();
        this.emit('event', { id: this.id, type });
        break;
      case 'navigate':
        if (sameOrigin) this.#send('navigate', { url });
        break;
      case 'external':
        if (url && !sameOrigin) this.emit('event', { id: this.id, type, url });
        break;
      case 'shortcut':
        if (sameOrigin) this.emit('event', { id: this.id, type, input: event.input });
        break;
      case 'favicon':
        if (sameOrigin && url === this.#url) {
          this.emit('event', { id: this.id, type, favicon: normalizeInstanceFavicon(event.favicon) });
        }
        break;
      case 'title':
        if (typeof event.title === 'string') {
          this.emit('event', { id: this.id, type, title: event.title.trim().slice(0, 160) });
        }
        break;
      case 'result': {
        if (!sameOrigin) return;
        const task = this.#tasks.get(event.requestId);
        if (!task) return;
        this.#tasks.delete(event.requestId);
        clearTimeout(task.timer);
        if (event.failed) task.reject(new Error('The Instance could not complete this request.'));
        else task.resolve(event.value);
        break;
      }
    }
  }

  #command(action, payload = {}) {
    if (this.isDestroyed()) return Promise.reject(closedError());
    return this.#native.request('instance.command', { id: this.id, action, ...payload });
  }

  #send(action, payload) {
    if (!this.#created || this.isDestroyed()) return;
    void this.#command(action, payload).catch(() => {
      if (!this.isDestroyed() && (action === 'reload' || action === 'navigate')) this.#failed();
    });
  }

  reloadIgnoringCache() { this.#send('reload'); }
  focus() { this.#send('focus'); }

  setShortcutLimit(limit) {
    if (!this.#created || this.isDestroyed() || this.#shortcutLimit === limit) return;
    this.#shortcutLimit = limit;
    this.#send('shortcuts', { limit });
  }

  zoom(delta) {
    if (!this.#created || ![0, 0.5, -0.5].includes(delta)) return;
    this.#zoom = delta === 0 ? 0 : Math.max(-6, Math.min(6, this.#zoom + delta));
    this.#send('zoom', { level: this.#zoom });
  }

  // Used only by the shell's fixed Agent Zero section and A0 Tag helpers.
  // Wry's synchronous JS callbacks cannot return a Promise's eventual value.
  executeJavaScript(script) {
    if (this.isDestroyed()) return Promise.reject(closedError());
    if (this.#tasks.size >= 8) return Promise.reject(new Error('The Instance is busy.'));
    const requestId = randomBytes(16).toString('hex');
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.#tasks.delete(requestId);
        reject(new Error('The Instance did not respond.'));
      }, PAGE_TASK_TIMEOUT_MS);
      this.#tasks.set(requestId, { timer, resolve, reject });
      this.#command('page-task', { requestId, script }).catch(error => {
        clearTimeout(timer);
        this.#tasks.delete(requestId);
        reject(error);
      });
    });
  }

  #cancelTasks(error) {
    for (const task of this.#tasks.values()) {
      clearTimeout(task.timer);
      task.reject(error);
    }
    this.#tasks.clear();
  }

  close() {
    if (this.isDestroyed()) return;
    this.#abort.abort();
    this.#unsubscribe();
    this.#settleLoad(closedError());
    this.#cancelTasks(closedError());
    if (this.#created) void this.#native.request('instance.close', { id: this.id }).catch(() => {});
  }
}

module.exports = { InstanceBrowser };

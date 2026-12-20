'use strict';

// Only the Rune process owns these pipes. In particular, never forward a
// renderer message as a native request, even when the method names match.
const { EventEmitter } = require('node:events');
const { createInterface } = require('node:readline');

const events = new EventEmitter();
const pending = new Map();
const handlers = new Map();
let sequence = 0;
let stopped = false;

function write(message) {
  if (!stopped) process.stdout.write(JSON.stringify(message) + '\n');
}

function post(action, payload = {}) {
  write({ type: 'native', action, payload });
}

function request(action, payload = {}) {
  if (stopped) return Promise.reject(new Error('Launcher is closing.'));
  const id = ++sequence;
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject });
    write({ type: 'native', id, action, payload });
  });
}

function on(name, handler) {
  events.on(name, handler);
  return () => events.off(name, handler);
}

function publish(action, payload, surface = 'main') {
  write({ type: 'event', surface, action, payload });
}

function handle(action, fn) {
  if (handlers.has(action)) throw new Error('Duplicate Launcher action: ' + action);
  handlers.set(action, fn);
}

function start({ authorize, shutdown }) {
  const lines = createInterface({ input: process.stdin, crlfDelay: Infinity });
  // Handles parent exit, including a crash or OS shutdown without a quit event.
  async function end() {
    if (stopped) return;
    stopped = true;
    for (const { reject } of pending.values()) reject(new Error('Launcher is closing.'));
    pending.clear();
    try {
      await shutdown();
    } finally {
      process.exit(0);
    }
  }
  lines.on('close', end);
  process.stdout.on('error', end);
  process.on('SIGTERM', end);
  process.on('SIGINT', end);
  lines.on('line', async line => {
    let message;
    try { message = JSON.parse(line); } catch { return; }
    const { type, id, action, payload, surface, error } = message || {};
    if (type === 'shutdown') return end();
    if (type === 'result') {
      const call = pending.get(id);
      if (!call) return;
      pending.delete(id);
      if (error) call.reject(new Error(error));
      else call.resolve(payload);
      return;
    }
    if (type === 'event') {
      events.emit(action, payload);
      return;
    }
    if (type !== 'invoke' || !Number.isSafeInteger(id)) return;
    const reply = { type: 'reply', id, surface };
    try {
      const handler = handlers.get(action);
      if (!handler || !authorize(surface, action, payload)) {
        write({ ...reply, error: 'This action is unavailable in this window.' });
        return;
      }
      const result = await handler({ surface }, payload);
      write({ ...reply, payload: result ?? null });
    } catch {
      // Exceptions can contain host paths, URLs and authentication headers.
      write({ ...reply, error: 'Launcher could not complete this request.' });
    }
  });
}

module.exports = {
  post, request, handle, publish, start, on,
  off: (name, handler) => events.off(name, handler)
};

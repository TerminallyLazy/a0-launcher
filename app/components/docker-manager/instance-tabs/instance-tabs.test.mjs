import assert from 'node:assert/strict';
import { test } from 'node:test';

class Element extends EventTarget {
  children = [];
  dataset = {};
  style = {};
  classList = { add() {}, remove() {}, toggle() {} };
  offsetWidth = 100;
  set innerHTML(_) { this.children = []; }
  setAttribute() {}
  removeAttribute() {}
  cloneNode() { return new Element(); }
  appendChild(child) { this.children.push(child); child.parent = this; }
  append(...children) { children.forEach(child => this.appendChild(child)); }
  remove() { this.parent.children = this.parent.children.filter(item => item !== this); }
  querySelectorAll() { return this.children.filter(item => item.dataset.tabId); }
  querySelector(selector) { return this.children.find(item => '.' + item.className === selector); }
  getBoundingClientRect() {
    const left = this.parent ? this.parent.children.indexOf(this) * 100 : 0;
    const width = this.parent ? this.offsetWidth : 600;
    return { left, width, right: left + width, top: 0, bottom: 40, height: 40 };
  }
  setPointerCapture(id) { this.captured = id; }
  releasePointerCapture() { this.captured = null; }
  pointer(type, x, y = 20) {
    this.dispatchEvent(Object.assign(new Event(type), { button: 0, pointerId: 7, clientX: x, clientY: y }));
  }
}

const strip = new Element();
const viewport = new Element();
const calls = [];
const timers = [];
globalThis.document = {
  body: new Element(),
  createElement: () => new Element(),
  querySelector: () => null,
  getElementById: id => ({ dmInstanceTabStrip: strip, dmInstanceTabViewport: viewport })[id]
};
globalThis.window = Object.assign(new EventTarget(), {
  setTimeout: fn => timers.push(fn),
  dockerManagerActions: {
    hideInstanceTabView: () => calls.push('hide'),
    syncInstanceTabBounds: () => calls.push('sync'),
    reorderInstanceTabs: ids => calls.push(ids),
    detachInstanceTab: id => { calls.push(['detach', id]); return { detached: true }; }
  }
});
await import('./instance-tabs.js');

function publish(title, ids = ['one', 'two']) {
  const tabs = ids.map(id => ({ id, title, canReload: true, active: id === 'one' }));
  window.__dmLastState = { instanceTabs: { tabs } };
  window.dispatchEvent(new CustomEvent('dm:state', { detail: window.__dmLastState }));
}

const handle = () => strip.children[1].querySelector('.dm-instance-tab-select');

test('a live state update preserves pointer capture until reorder and then applies the latest title', () => {
  publish('Initial');
  calls.length = 0;
  const button = handle();
  button.pointer('pointerdown', 120);
  button.pointer('pointermove', 290);
  publish('Changed');
  assert.equal(handle(), button);
  assert.deepEqual(calls, ['hide']);
  button.pointer('pointerup', 290);
  assert.equal(document.body.children.length, 0);
  assert.deepEqual(calls, ['hide', 'sync', ['two', 'one']]);
  timers.splice(0).forEach(fn => fn());
  assert.equal(handle().title, 'Changed');
});

test('a canceled drag restores the view, never sends a stale order and permits a new drag-out', () => {
  for (const cancel of [
    () => handle().pointer('lostpointercapture', 290),
    () => window.dispatchEvent(new Event('blur')),
    () => publish('Remaining', ['one'])
  ]) {
    publish('Initial');
    calls.length = 0;
    const button = handle();
    button.pointer('pointerdown', 120);
    button.pointer('pointermove', 290);
    cancel();
    button.pointer('pointerup', 290);
    assert.equal(document.body.children.length, 0);
    assert.equal(button.captured, null);
    assert.equal(calls[0], 'hide');
    assert.ok(calls.slice(1).length && calls.slice(1).every(call => call === 'sync'));
    timers.splice(0).forEach(fn => fn());
  }
  calls.length = 0;
  handle().pointer('pointerdown', 120);
  handle().pointer('pointermove', 120, 60);
  handle().pointer('pointerup', 120, 60);
  assert.deepEqual(calls, ['hide', ['detach', 'one']]);
});

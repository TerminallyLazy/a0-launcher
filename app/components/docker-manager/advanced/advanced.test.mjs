import assert from 'node:assert/strict';
import { test } from 'node:test';
import { setImmediate as settle } from 'node:timers/promises';

class Element extends EventTarget {
  children = [];
  dataset = {};
  constructor(tag) { super(); this.tag = tag; }
  setAttribute(key, value) { this[key] = value; }
  append(...children) { this.children.push(...children); }
  appendChild(child) { this.append(child); child.parent = this; }
  remove() { this.parent.children = this.parent.children.filter(item => item !== this); }
  click() { this.dispatchEvent(new Event('click')); }
  showModal() { this.open = true; }
  close(value = '') {
    this.returnValue = value;
    this.dispatchEvent(new Event('close'));
  }
}

async function workspace(name, actions) {
  const body = new Element('body');
  const controls = new Map([
    'developerEditor', 'openDeveloperProjectBtn', 'buildDeveloperProjectBtn', 'saveDeveloperFileBtn'
  ].map(id => [id, new Element('button')]));
  const editor = {
    session: { setUseWorker() {}, setMode() {} }, commands: { addCommand() {} },
    setTheme() {}, setOptions() {}, clearSelection() {}, resize() {},
    on(event, fn) { this[event] = fn; },
    getValue() { return this.value; },
    setValue(value) { this.value = value; this.change(); }
  };
  globalThis.document = {
    body, createElement: tag => new Element(tag), querySelectorAll: () => [],
    getElementById: id => controls.get(id) || body.children.find(child => child.id === id)
  };
  const dirty = [];
  globalThis.window = Object.assign(new EventTarget(), {
    setTimeout, ace: { config: { set() {} }, edit: () => editor },
    dockerManagerActions: {
      openDeveloperProject: async () => ({
        name, token: 'synthetic', files: [{ name: 'Dockerfile', content: 'initial' }]
      }),
      ...actions
    }
  });
  window.addEventListener('dm:project-dirty', event => dirty.push(event.detail));
  await import(`./advanced.js?fixture=${encodeURIComponent(name)}`);
  const click = id => controls.get(id).click();
  click('openDeveloperProjectBtn');
  await settle();
  return { click, dirty, editor, dialog: () => document.getElementById('dmConfirmDialog') };
}

test('Build requires explicit approval in one labelled modal and treats a project name as text', async () => {
  const calls = [];
  const { click, dialog } = await workspace('<test-project>', {
    runDeveloperProject: async payload => { calls.push(payload); return { opId: 'op' }; }
  });
  click('buildDeveloperProjectBtn');
  const modal = dialog();
  assert.equal(modal.tag, 'dialog');
  assert.equal(modal.open, true);
  const [header, body, footer] = modal.children;
  assert.equal(modal['aria-labelledby'], header.children[0].id);
  assert.equal(header.children[0].textContent, 'Build <test-project>?');
  assert.equal(modal['aria-describedby'], body.children[0].id);
  assert.match(body.children[0].textContent, /run commands/);
  assert.equal(footer.children[0].autofocus, true);
  click('buildDeveloperProjectBtn');
  await settle();
  assert.equal(document.body.children.length, 1);
  assert.equal(calls.length, 0);
  modal.close(); // Escape closes a native dialog without an affirmative value.
  await settle();
  assert.equal(dialog(), undefined);
  assert.equal(calls.length, 0);
  click('buildDeveloperProjectBtn');
  dialog().children[2].children[1].click();
  await settle();
  assert.deepEqual(calls.map(call => [call.action, call.projectToken]), [['build', 'synthetic']]);
});

test('dirty transitions survive edits during save, undo, canceled replacement and explicit discard', async () => {
  const save = Promise.withResolvers();
  const { click, dirty, editor, dialog } = await workspace('workspace', {
    saveDeveloperProjectFile: () => save.promise
  });
  editor.setValue('first change');
  click('saveDeveloperFileBtn');
  editor.setValue('later change');
  save.resolve(true);
  await settle();
  assert.deepEqual(dirty, [true]);
  editor.setValue('first change');
  assert.deepEqual(dirty, [true, false]);
  editor.setValue('new change');
  click('saveDeveloperFileBtn');
  await settle();
  assert.deepEqual(dirty, [true, false, true, false]);
  editor.setValue('unsaved');
  click('openDeveloperProjectBtn');
  dialog().children[2].children[0].click();
  await settle();
  assert.equal(editor.getValue(), 'unsaved');
  assert.equal(dirty.at(-1), true);
  click('openDeveloperProjectBtn');
  dialog().children[2].children[1].click();
  await settle();
  assert.equal(editor.getValue(), 'initial');
  assert.deepEqual(dirty, [true, false, true, false, true, false]);
});

// Onboarding finish ordering (ui/src/ui/onboarding.js), run on a minimal stand-in DOM and a fake Tauri core: a strip
// change still saving when the user finishes must reach the core before onboarding is marked done and the window closes.
import { test } from 'node:test';
import assert from 'node:assert/strict';

function element() {
  const listeners = {};
  return {
    listeners,
    dataset: {},
    style: { setProperty() {} },
    classList: { toggle() {}, add() {}, remove() {}, contains: () => false },
    addEventListener(type, fn) { (listeners[type] ||= []).push(fn); },
    removeAttribute() {},
    setAttribute() {},
    append() {},
    replaceChildren() {},
    querySelector: () => null,
    querySelectorAll: () => [],
  };
}

async function openPage(name, settings, invoke) {
  const elements = new Map();
  globalThis.window = {
    __TAURI__: { core: { invoke }, event: { listen: async () => () => {} } },
    __BUSYHOLM_BOOT__: { surface: 'settings', os: 'macos', settings, strip: { supported: true } },
    addEventListener() {},
    dispatchEvent() {},
  };
  globalThis.location = { search: '', pathname: '/onboarding.html', href: '', replace() {} };
  globalThis.document = Object.assign(element(), {
    createElement: element,
    createTextNode: element,
    documentElement: element(),
    body: element(),
    getElementById(id) {
      if (!elements.has(id)) elements.set(id, element());
      return elements.get(id);
    },
  });
  await import('../../src/ui/onboarding.js?' + name);

  return elements;
}

test('finishing waits for a strip change that is still saving', async () => {
  const log = [];
  let releaseSave;
  const settings = { strip: { layer_mode: 'on_top', height: 112 }, other: { reduced_motion: 'follow_os' } };
  const invoke = (cmd, args) => {
    if (cmd === 'bh_set_settings') {
      assert.equal(args.base.strip.height, 112);
      assert.equal(args.settings.strip.height, 136);
      log.push('save started');
      return new Promise((resolve) => { releaseSave = () => { log.push('save done'); resolve(args.settings); }; });
    }
    if (cmd === 'bh_onboarding' && args.action === 'get') return new Promise(() => {}); // keep the page from rendering
    log.push(cmd === 'bh_onboarding' ? 'onboarding ' + args.action : cmd);
    return Promise.resolve(null);
  };
  const elements = await openPage('pending', settings, invoke);

  for (const fn of document.listeners.change) fn({ target: { name: 'height', value: '136' } });
  const finished = elements.get('ob-skip').listeners.click[0]();
  for (let k = 0; k < 10; k++) await Promise.resolve();
  assert.deepEqual(log, ['save started'], 'nothing closes while the save is open');
  releaseSave();
  await finished;
  assert.deepEqual(log, ['save started', 'save done', 'onboarding done', 'bh_close']);
});

test('Get started clears an earlier Skip setup error', async () => {
  globalThis.Node = Object;
  const elements = await openPage('skip-error', { strip: { height: 112 } }, async (cmd, args) => {
    if (cmd === 'bh_onboarding' && args.action === 'get') return { done: false };
    if (cmd === 'bh_onboarding') throw new Error('disk full');
    return null;
  });
  document.querySelector = (selector) => selector === '.ob-main' ? element() : null;
  await new Promise(setImmediate);
  assert.equal(document.documentElement.dataset.obStep, 'welcome');
  await elements.get('ob-skip').listeners.click[0]();
  assert.equal(elements.get('ob-finish-error').hidden, false);
  await elements.get('ob-next').listeners.click[0]();
  assert.equal(document.documentElement.dataset.obStep, 'choose');
  assert.equal(elements.get('ob-finish-error').hidden, true);
});

test('a failed completion write leaves onboarding open for retry', async () => {
  const log = [];
  let fail = true;
  const elements = await openPage('retry', {}, async (cmd, args) => {
    if (cmd === 'bh_onboarding' && args.action === 'get') return new Promise(() => {});
    log.push(cmd);
    if (cmd === 'bh_onboarding' && fail) throw new Error('disk full');
  });
  const finish = elements.get('ob-skip').listeners.click[0];
  await finish();
  assert.deepEqual(log, ['bh_onboarding']);
  assert.equal(elements.get('ob-finish-error').hidden, false);
  assert.match(elements.get('ob-finish-error').textContent, /could not save/i);
  fail = false;
  await finish();
  assert.deepEqual(log, ['bh_onboarding', 'bh_onboarding', 'bh_close']);
});

for (const button of ['ob-skip', 'ob-next']) {
  test(`double clicking ${button} finishes onboarding only once`, async () => {
    globalThis.Node = Object;
    const log = [];
    let release;
    const pending = new Promise((resolve) => { release = resolve; });
    const elements = await openPage(button, { strip: { height: 112 } }, async (cmd, args) => {
      if (cmd === 'bh_onboarding' && args.action === 'get') return { done: false };
      if (cmd === 'bh_onboarding') {
        log.push(args.action);
        await pending;
      }
      if (cmd === 'bh_close') log.push('close');
    });
    document.querySelector = (selector) => selector === '.ob-main' ? element() : null;
    await new Promise(setImmediate);
    const click = elements.get(button).listeners.click[0];
    if (button === 'ob-next') {
      await click(); // choose
      await click(); // strip
      await click(); // done
      assert.equal(document.documentElement.dataset.obStep, 'done');
    }
    const first = click();
    await new Promise(setImmediate);
    const second = click();
    release();
    await Promise.all([first, second]);
    assert.deepEqual(log, ['done', 'close']);
  });
}

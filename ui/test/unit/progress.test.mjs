import { test } from 'node:test';
import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';

class Element {
  dataset = {};
  classList = { toggle() {} };
  children = [];
  append(child) { this.children.push(child); }
  replaceChildren() { this.children = []; }
  contains() { return false; }
  querySelectorAll() { return []; }
  addEventListener() {}
  setAttribute() {}
  get content() { return { firstChild: new Element() }; }
}

// Stand in for the two bundles supplied by the UI build. One ledger day earns one plank.
const bundles = {
  './grow.js': 'export const grow = (_, ledger) => ({ earned: { planks: Object.keys(ledger.days).length } });',
  './art.js': 'export const portrait = () => null;',
};
registerHooks({
  resolve(specifier, context, next) {
    if (Object.hasOwn(bundles, specifier)) return { shortCircuit: true, url: 'data:text/javascript,' + encodeURIComponent(bundles[specifier]) };
    return next(specifier, context);
  },
});

for (const surface of ['popover', 'details']) {
  test(`${surface} refreshes today's materials at midnight without new world data`, async (t) => {
    let tick;
    t.mock.method(globalThis, 'setInterval', (fn, ms) => { if (ms === 30000) tick = fn; });
    let now = new Date(2026, 11, 25, 23, 59, 45).getTime();
    t.mock.method(Date, 'now', () => now);
    const elements = new Map();
    globalThis.Node = Element;
    globalThis.location = { search: '' };
    globalThis.document = Object.assign(new Element(), {
      documentElement: new Element(),
      createElement: () => new Element(),
      getElementById(id) {
        if (!elements.has(id)) elements.set(id, new Element());
        return elements.get(id);
      },
    });
    globalThis.window = {
      __TAURI__: { core: { invoke: async () => null }, event: { listen: async () => () => {} } },
      __BUSYHOLM_BOOT__: { settings: {}, world_inputs: { seed: 1, choices: {}, ledger: { days: { '2026-12-25': {} } } } },
    };
    await import(`../../src/ui/${surface}.js`);
    await new Promise(setImmediate);
    const today = () => elements.get('holm').children[1].children.at(-1).textContent;
    assert.equal(today(), 'Today +1 plank');
    now += 30000;
    tick();
    await new Promise(setImmediate);
    assert.equal(today(), 'Nothing gathered yet today');
  });
}

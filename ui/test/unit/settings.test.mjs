import { test } from 'node:test';
import assert from 'node:assert/strict';
import { setImmediate } from 'node:timers/promises';

// Exercise the real change handlers and their shared save queue without a webview.
test('changes made during a save survive the refresh of all controls', async () => {
  const controls = new Map();
  class Element {
    dataset = {};
    style = { setProperty() {} };
    classList = { toggle() {} };
    options = [];
    append(child) { this.options.push(child); }
    replaceChildren() { this.options = []; }
    querySelector() { return null; }
    querySelectorAll() { return []; }
    setAttribute(key, value) {
      if (key === 'data-path') controls.set(value, this);
      if (key === 'value') this.value = value;
    }
    addEventListener(type, fn) { this[type] = fn; }
    get content() { return { firstChild: new Element() }; }
  }
  globalThis.Node = Element;
  globalThis.document = {
    documentElement: new Element(),
    getElementById: () => new Element(),
    createElement: () => new Element(),
    createTextNode: () => new Element(),
    querySelectorAll: () => [],
  };
  globalThis.location = { search: '?noredirect=1', pathname: '/settings.html' };
  const saves = [];
  let release;
  const invoke = async (cmd, args) => {
    if (cmd !== 'bh_set_settings') return null;
    saves.push(args.settings);
    if (saves.length === 1) await new Promise((resolve) => { release = resolve; });
    return args.settings;
  };
  globalThis.window = {
    __TAURI__: { core: { invoke }, event: { listen: async () => () => {} } },
    __BUSYHOLM_BOOT__: { surface: 'settings', os: 'macos', settings: {}, strip: { supported: true } },
  };
  await import('../../src/ui/settings.js');
  await setImmediate();
  function change(path, props) {
    Object.assign(controls.get(path), props).change();
  }
  change('strip.enabled', { checked: false });
  await setImmediate();
  change('notifications.errors', { checked: false });
  change('ambient.idle_minutes', { value: '15' });
  change('strip.height', { value: '136' });
  assert.equal(saves.length, 1);
  release();
  await setImmediate();
  assert.deepEqual(saves.map(s => [s.strip.enabled, s.notifications.errors, s.ambient.idle_minutes, s.strip.height]), [
    [false, true, null, 112],
    [false, false, null, 112],
    [false, false, 15, 112],
    [false, false, 15, 136],
  ]);
});

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { setImmediate, setTimeout } from 'node:timers/promises';

async function openSettings(name, invoke) {
  const ids = new Map();
  const controls = new Map();
  class Element {
    dataset = {};
    style = { setProperty() {} };
    classList = { toggle() {} };
    options = [];
    append(child) { this.options.push(child); }
    replaceChildren() { this.options = []; }
    querySelector(selector) { return selector === 'code.path' ? new Element() : null; }
    focus() {}
    showModal() {}
    close() {}
    get text() { return this.textContent || this.options.map(child => child.text).join(' '); }
    querySelectorAll() { return []; }
    setAttribute(key, value) {
      if (key === 'id') ids.set(value, this);
      if (key === 'data-path') controls.set(value, this);
      if (key === 'value') this.value = value;
    }
    addEventListener(type, fn) { if (type !== "close") this[type] = fn; }
    get content() { return { firstChild: new Element() }; }
  }
  globalThis.Node = Element;
  globalThis.document = {
    documentElement: new Element(),
    body: new Element(),
    getElementById(id) {
      if (!ids.has(id)) ids.set(id, new Element());
      return ids.get(id);
    },
    createElement: () => new Element(),
    createTextNode: () => new Element(),
    querySelectorAll: () => [],
  };
  globalThis.location = { search: '?noredirect=1', pathname: '/settings.html' };
  globalThis.window = {
    __TAURI__: { core: { invoke }, event: { listen: async () => () => {} } },
    __BUSYHOLM_BOOT__: { surface: 'settings', os: 'macos', settings: {}, strip: { supported: true } },
  };
  await import('../../src/ui/settings.js?' + name);
  await setImmediate();
  return { ids, controls };
}

// Exercise the real change handlers and their shared save queue without a webview.
test('changes made during a save survive the refresh of all controls', async () => {
  const saves = [];
  let release;
  const invoke = async (cmd, args) => {
    if (cmd !== 'bh_set_settings') return null;
    saves.push(args.settings);
    if (saves.length === 1) await new Promise((resolve) => { release = resolve; });
    return args.settings;
  };
  const { controls } = await openSettings('save', invoke);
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

for (const blocked of [true, false]) {
  test('Disconnect all reports a ' + (blocked ? 'blocked preview' : 'partial disconnect'), async () => {
    const claude = { part: 'claude_hooks', connected: true };
    const codex = { part: 'codex_hooks', connected: true };
    const warning = 'Claude settings are not valid JSON.';
    const { ids } = await openSettings('disconnect-' + blocked, async (cmd) => {
      if (cmd === 'bh_connect_status') return { parts: blocked ? [claude] : [claude, codex] };
      if (cmd === 'bh_disconnect_preview') return {
        token: 1, noop: blocked, notes: [warning], files: blocked ? [] : [{ path: 'hooks.json' }],
      };
      if (cmd === 'bh_connect_apply') return { parts: [claude, { ...codex, connected: false }], any_connected: true };
      return null;
    });
    await ids.get('disconnect-all').click();
    const dialog = document.body.options.at(-1).text;
    assert.ok(dialog.includes(warning));
    assert.doesNotMatch(dialog, /Nothing is connected/);
    if (blocked) {
      assert.ok(!ids.has('confirm-ok'));
    } else {
      await ids.get('confirm-ok').click();
      await setTimeout(50); // announce updates the live region after 30 ms
      assert.match(ids.get('bh-live-polite').textContent, /Claude Code hooks.*still connected/);
      assert.equal(ids.get('disconnect-all').disabled, false);
    }
  });
}

for (const notes of [[], ['The Claude status line stays.']]) {
  test('Disconnect all says the bell and flag stop ' + (notes.length ? 'only when nothing stays' : 'when everything goes'), async () => {
    const { ids } = await openSettings('bell-' + notes.length, async (cmd) => {
      if (cmd === 'bh_connect_status') return { parts: [{ part: 'claude_hooks', connected: true }] };
      if (cmd === 'bh_disconnect_preview') return { token: 1, noop: false, notes, files: [{ path: 'settings.json' }] };
      return null;
    });
    await ids.get('disconnect-all').click();
    assert.equal(document.body.options.at(-1).text.includes('The bell and flag stop until you connect again.'), !notes.length);
  });
}


test('Delete everything says to close and start again after a changed file refuses it', async () => {
  let deletes = 0;
  const { ids } = await openSettings('delete-again', async (cmd) => {
    if (cmd === 'bh_connect_status') return { parts: [] };
    if (cmd === 'bh_disconnect_preview') return { token: 1, noop: false, notes: [], files: [{ path: 'settings.json' }] };
    if (cmd === 'bh_delete_everything') {
      deletes += 1;
      throw deletes === 1
        ? '/home/example/settings.json changed after the preview; nothing was written'
        : 'This preview is out of date, so nothing was changed. Please preview again.';
    }
    return null;
  });
  await ids.get('delete-everything').click();
  await ids.get('confirm-ok').click();
  await setImmediate();
  let dialog = document.body.options.at(-1).text;
  assert.ok(dialog.includes('changed after the preview; nothing was written. Close this and choose Delete everything again.'), dialog);

  await ids.get('confirm-ok').click();
  await setImmediate();
  dialog = document.body.options.at(-1).text;
  assert.ok(dialog.includes('This preview is out of date, so nothing was changed. Close this and choose Delete everything again.'), dialog);
  assert.ok(!dialog.includes('Please preview again. Close this'), dialog);
});


test('Delete everything does not repeat a refusal already shown in the question', async () => {
  const lead = 'The Claude settings differ from the copy Busyholm wrapped.';
  const long = 'The entry in the shell integration file differs from the copy Busyholm added, so Busyholm will not remove it.';
  const { ids } = await openSettings('delete-note-once', async (cmd) => {
    if (cmd === 'bh_connect_status') return { parts: [] };
    if (cmd === 'bh_disconnect_preview') return { token: 1, noop: false, notes: [lead, long], files: [{ path: 'settings.json' }] };
    if (cmd === 'bh_delete_everything') throw 'install manifest: ' + [lead, long].join('; ');
    return null;
  });
  await ids.get('delete-everything').click();
  await ids.get('confirm-ok').click();
  await setImmediate();
  const dialog = document.body.options.at(-1).text;
  assert.equal(dialog.split(long).length - 1, 1, dialog);
  assert.ok(dialog.includes('Nothing was disconnected or deleted. Close this and choose Delete everything again.'), dialog);
  assert.ok(!dialog.includes('install manifest:'), dialog);
});

// SPEC 9.1 WP-11 test 3: axe-core reports 0 serious (or critical) issues, and keyboard paths
// complete in the details window and settings (plus the popover and onboarding).
import { test, before, after } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { start, axe, DEFAULT_SETTINGS, CONNECT, REPO, rendered } from '../harness.mjs';

let h;
before(async () => (h = await start()));
after(async () => h && h.close());

const snap = (n) => JSON.parse(readFileSync(join(REPO, 'fixtures', 'contracts', 'snapshot.v2', 'valid', n), 'utf8'));
// A busy scene: the six-agent demo scenario from the UI itself (needs-you, error, limited, idle).
async function busy() {
  const { SCENARIOS } = await import('../../src/ui/scenarios.js');
  return { ...SCENARIOS.attention, demo: false };
}
const connected = () => ({ ...CONNECT, parts: CONNECT.parts.map((p) => ({ ...p, connected: p.available, pending_review: p.part === 'codex_hooks' })), any_connected: true });

const SURFACES = [
  ['popover', { width: 360, height: 480 }],
  ['details', { width: 440, height: 560 }],
  ['settings', { width: 560, height: 640 }],
  ['onboarding', { width: 560, height: 640 }],
];

for (const [surface, viewport] of SURFACES) {
  for (const colorScheme of ['light', 'dark']) {
    test(`axe: ${surface} (${colorScheme}) has no serious or critical violations`, async () => {
      const s = await busy();
      const p = await h.page({ snapshot: s, settings: DEFAULT_SETTINGS, connect: connected(), onboarded: surface !== 'onboarding', surface }, { viewport, colorScheme });
      await p.goto(h.base + surface + '.html');
      await p.waitForTimeout(400);
      const v = await axe(p);
      assert.deepEqual(v, [], JSON.stringify(v, null, 1));
      assert.deepEqual(p.errors, []);
      await p.ctx.close();
    });
  }
}

for (const colorScheme of ['light', 'dark']) {
  test(`axe: popover empty states (${colorScheme}): nothing running, and hooks not connected`, async () => {
    const { SCENARIOS } = await import('../../src/ui/scenarios.js');
    for (const k of ['quiet', 'none']) {
      const p = await h.page({ snapshot: { ...SCENARIOS[k], demo: false }, settings: DEFAULT_SETTINGS, connect: CONNECT }, { colorScheme });
      await p.goto(h.base + 'popover.html');
      await p.waitForTimeout(300);
      assert.deepEqual(await axe(p), [], k);
      await p.ctx.close();
    }
  });
}

test('axe: onboarding preview step and settings dialogs have no serious violations', async () => {
  const p = await h.page({ snapshot: await busy(), settings: DEFAULT_SETTINGS, connect: CONNECT, onboarded: false, surface: 'settings' }, { viewport: { width: 560, height: 640 } });
  await p.goto(h.base + 'onboarding.html');
  for (let i = 0; i < 6 && !(await p.$('[data-step="preview"]:not([hidden])')); i++) await p.click('#ob-next');
  assert.ok(await p.$('[data-step="preview"]:not([hidden])'), 'reached the preview step');
  assert.deepEqual(await axe(p), []);
  await p.ctx.close();
  const q = await h.page({ snapshot: await busy(), settings: DEFAULT_SETTINGS, connect: connected(), surface: 'settings' }, { viewport: { width: 560, height: 640 } });
  await q.goto(h.base + 'settings.html');
  await q.waitForSelector('#disconnect-all:not([disabled])');
  await q.click('#disconnect-all');
  await q.waitForSelector('dialog[open]');
  await q.waitForTimeout(400); // let the open animation finish so contrast is measured on final colours
  assert.deepEqual(await axe(q), []);
  await q.ctx.close();
});

/** Tab through the page; returns the sequence of focused element keys (stops when it cycles). */
async function tabWalk(p, max = 80) {
  const seen = [];
  for (let i = 0; i < max; i++) {
    await p.keyboard.press('Tab');
    const k = await p.evaluate(() => {
      const e = document.activeElement;
      if (!e || e === document.body) return 'body';
      return e.tagName + '#' + (e.id || '') + '[' + (e.dataset.path || e.dataset.part || e.dataset.agent || e.getAttribute('aria-label') || e.textContent.trim().slice(0, 24)) + ']';
    });
    if (seen.length && k === seen[0]) break;
    seen.push(k);
  }
  return seen;
}


/** Mark the expected tab stops in DOM order. A radio group is one tab stop, as the browser treats it. */
async function markTabStops(p) {
  return p.evaluate(() => {
    const visible = (el) => {
      if (!el || el.closest('[hidden]')) return false;
      const cs = getComputedStyle(el);
      return cs.display !== 'none' && cs.visibility === 'visible' && el.getClientRects().length > 0;
    };
    const all = [...document.querySelectorAll('button, input, select, textarea, a[href], [tabindex]')].filter((el) => visible(el) && !el.disabled && el.tabIndex >= 0);
    const stops = [];
    const chosenRadio = new Map();
    for (const el of all) {
      if (el.type === 'radio') {
        if (!chosenRadio.has(el.name)) {
          const group = all.filter((x) => x.type === 'radio' && x.name === el.name);
          chosenRadio.set(el.name, group.find((x) => x.checked) || group[0]);
        }
        if (chosenRadio.get(el.name) !== el) continue;
      }
      el.dataset.kbdOrder = String(stops.length);
      stops.push(el);
    }
    return stops.map((el, i) => ({ key: String(i), label: el.id || el.dataset.path || el.dataset.section || el.getAttribute('aria-label') || el.textContent.trim().replace(/\s+/g, ' ').slice(0, 50) }));
  });
}

async function readFocus(p) {
  return p.evaluate(() => {
    const el = document.activeElement;
    if (!el || el === document.body) return { key: 'body', outlineWidth: 0, outlineStyle: 'none', label: 'body' };
    const cs = getComputedStyle(el);
    return { key: el.dataset.kbdOrder || 'unmarked', outlineWidth: parseFloat(cs.outlineWidth), outlineStyle: cs.outlineStyle, label: el.id || el.dataset.path || el.textContent.trim().replace(/\s+/g, ' ').slice(0, 50) };
  });
}

const REQUIRED_SETTINGS_CONTROLS = [
  '[data-section="agents"]', '[data-section="strip"]', '[data-section="sky"]', '[data-section="sound"]',
  '[data-section="notifications"]', '[data-section="ambient"]', '[data-section="privacy"]', '[data-section="other"]',
  '#part-claude_hooks-b', '#part-claude_statusline-b', '#part-codex_hooks-b', '#statusline-usage', '#disconnect-all', '#run-setup',
  '[data-path="agents.species.claude"]', '[data-path="agents.species.codex"]', '[data-path="agents.species.opencode"]',
  '[data-path="agents.species.antigravity"]', '[data-path="agents.species.gemini"]', '[data-path="agents.species.other"]',
  '[data-path="strip.enabled"]', '[data-path="strip.only_when_needed"]', '[data-path="strip.height"]', '[data-path="strip.layer_mode"]:checked',
  '[data-path="strip.hover_fade"]', '[data-path="strip.show_over_fullscreen"]',
  '[data-path="sky.mode"]:checked', '[data-path="sky.hemisphere"]:checked',
  '[data-path="sound.bell"]', '[data-path="sound.volume"]', '[data-path="sound.quiet_hours"]',
  '[data-path="sound.quiet_hours.start"]', '[data-path="sound.quiet_hours.end"]',
  '[data-path="notifications.needs_you"]', '[data-path="notifications.renotify"]', '[data-path="notifications.long_turn"]', '[data-path="notifications.errors"]',
  '[data-path="ambient.idle_minutes"]', '[data-path="ambient.shortcut"]',
  '[data-path="privacy.history_backfill"]', '#delete-everything',
  '[data-path="other.launch_at_login"]', '[data-path="other.reduced_motion"]:checked', '#notices-btn',
];

async function expectTabOrder(p, label, required = []) {
  await p.evaluate(() => document.activeElement && document.activeElement.blur && document.activeElement.blur());
  const expected = await markTabStops(p);
  assert.ok(expected.length > 0, label + ': the page has keyboard controls');
  for (const selector of required) {
    const key = await p.evaluate((sel) => {
      const el = document.querySelector(sel);
      return el && el.dataset.kbdOrder !== undefined ? el.dataset.kbdOrder : null;
    }, selector);
    assert.ok(key !== null, label + ': required control is a keyboard stop: ' + selector);
  }
  const actual = [];
  for (let i = 0; i < expected.length * 4 && actual.length < expected.length; i++) {
    await p.keyboard.press('Tab');
    const focus = await readFocus(p);
    if (!actual.length || actual[actual.length - 1].key !== focus.key) actual.push(focus);
  }
  assert.deepEqual(actual.map((x) => x.key), expected.map((x) => x.key), label + ': Tab reaches every control in DOM order; expected ' + JSON.stringify(expected) + ' got ' + JSON.stringify(actual));
  for (const x of actual) assert.ok(x.outlineWidth >= 2 && x.outlineStyle !== 'none', label + ': focus is visible on ' + x.label);
  await p.keyboard.press('Shift+Tab');
  const back = await readFocus(p);
  assert.equal(back.key, expected.length > 1 ? expected[expected.length - 2].key : expected[0].key, label + ': Shift+Tab moves back out of the last control');
  return { expected, actual };
}

test('keyboard: details window reaches every control and moves through agents with the arrow keys', async () => {
  const s = await busy();
  const p = await h.page({ snapshot: s, settings: DEFAULT_SETTINGS, connect: connected(), surface: 'details' }, { viewport: { width: 440, height: 560 } });
  await p.goto(h.base + 'details.html');
  await rendered(p, s.t);
  const walk = await tabWalk(p);
  const focusable = await p.evaluate(() => [...document.querySelectorAll('button:not([disabled]), a[href], input:not([disabled]), select:not([disabled]), [tabindex="0"]')].filter((e) => e.offsetParent !== null).length);
  assert.ok(walk.length >= focusable, `tab reaches all ${focusable} stops (got ${walk.length}: ${walk.join(', ')})`);
  // Roving focus inside the agent list
  await p.focus('.agent-row[tabindex="0"]');
  const ids = [];
  for (let i = 0; i < s.agents.length + 1; i++) {
    ids.push(await p.evaluate(() => document.activeElement.dataset.agent));
    await p.keyboard.press('ArrowDown');
  }
  const main = s.agents.filter((a) => !a.parent).length;
  assert.equal(new Set(ids.filter(Boolean)).size, main, 'ArrowDown visits every agent row');
  await p.keyboard.press('Home');
  assert.equal(await p.evaluate(() => document.activeElement.dataset.state), 'needs_you', 'Home goes to the first row (needs you first)');
  assert.deepEqual(p.errors, []);
  await p.ctx.close();
});

test('keyboard: settings changes a switch, opens Disconnect all, traps focus, Escape returns focus', async () => {
  const p = await h.page({ snapshot: await busy(), settings: DEFAULT_SETTINGS, connect: connected(), surface: 'settings' }, { viewport: { width: 560, height: 640 } });
  await p.goto(h.base + 'settings.html');
  await p.waitForSelector('#disconnect-all:not([disabled])');
  const walk = await tabWalk(p, 160);
  assert.ok(walk.some((k) => k.includes('notifications.renotify')), 'tab reaches the re-notify switch');
  assert.ok(walk.some((k) => k.includes('disconnect-all')), 'tab reaches Disconnect all');
  // Toggle a switch with Space
  await p.focus('[data-path="notifications.renotify"]');
  await p.keyboard.press('Space');
  await p.waitForFunction(() => window.__bhSettings && window.__bhSettings.saved.notifications.renotify === false);
  // Open the dialog with Enter
  await p.focus('#disconnect-all');
  await p.keyboard.press('Enter');
  await p.waitForSelector('dialog[open]');
  for (let i = 0; i < 8; i++) {
    await p.keyboard.press('Tab');
    assert.ok(await p.evaluate(() => !!document.activeElement.closest('dialog[open]')), 'focus stays inside the open dialog');
  }
  await p.keyboard.press('Escape');
  await p.waitForFunction(() => !document.querySelector('dialog[open]'));
  assert.equal(await p.evaluate(() => document.activeElement.id), 'disconnect-all', 'focus returns to the button that opened the dialog');
  // Confirm path by keyboard: Enter on Disconnect all, then on the confirm button
  await p.keyboard.press('Enter');
  await p.waitForSelector('dialog[open] #confirm-ok');
  await p.focus('#confirm-ok');
  await p.keyboard.press('Enter');
  await p.waitForFunction(() => window.__fake.calls.some((c) => c.cmd === 'bh_connect_apply'));
  assert.deepEqual(p.errors, []);
  await p.ctx.close();
});


test('keyboard: settings reaches every control in DOM order and shows focus', async () => {
  const settings = JSON.parse(JSON.stringify(DEFAULT_SETTINGS));
  settings.sound.quiet_hours = { start: '22:00', end: '07:00' };
  const p = await h.page({ snapshot: await busy(), settings, connect: connected(), surface: 'settings' }, { viewport: { width: 560, height: 640 } });
  await p.goto(h.base + 'settings.html');
  await p.waitForFunction(() => window.__bhSettings && window.__bhSettings.saved);
  await p.waitForSelector('#disconnect-all:not([disabled])');
  await expectTabOrder(p, 'settings', REQUIRED_SETTINGS_CONTROLS);
  assert.deepEqual(p.errors, []);
  await p.ctx.close();
});


test('keyboard: onboarding reaches every control in DOM order on the choose and strip steps', async () => {
  const p = await h.page({ snapshot: await busy(), settings: DEFAULT_SETTINGS, connect: CONNECT, onboarded: false, surface: 'settings' }, { viewport: { width: 560, height: 640 } });
  await p.goto(h.base + 'onboarding.html');
  await p.waitForFunction(() => document.documentElement.dataset.obStep === 'welcome');
  await p.click('#ob-next');
  await p.waitForFunction(() => document.documentElement.dataset.obStep === 'choose');
  await expectTabOrder(p, 'onboarding choose');
  await p.goto(h.base + 'onboarding.html?step=strip');
  await p.waitForFunction(() => document.documentElement.dataset.obStep === 'strip');
  await expectTabOrder(p, 'onboarding strip');
  assert.deepEqual(p.errors, []);
  await p.ctx.close();
});

test('keyboard: onboarding completes with the keyboard alone', async () => {
  const p = await h.page({ snapshot: await busy(), settings: DEFAULT_SETTINGS, connect: CONNECT, onboarded: false, surface: 'settings' }, { viewport: { width: 560, height: 640 } });
  await p.goto(h.base + 'onboarding.html');
  for (let i = 0; i < 20; i++) {
    if (await p.evaluate(() => window.__fake.calls.some((c) => c.cmd === 'bh_onboarding' && c.args.action === 'done'))) break;
    await p.focus('#ob-next');
    await p.keyboard.press('Enter');
    await p.waitForTimeout(60);
  }
  const calls = await p.evaluate(() => window.__fake.calls.map((c) => c.cmd + (c.args && c.args.action ? ':' + c.args.action : '')));
  assert.ok(calls.includes('bh_connect_preview'), 'onboarding previewed the hook changes');
  assert.ok(calls.includes('bh_connect_apply'), 'onboarding applied the previewed plan');
  assert.ok(calls.includes('bh_onboarding:done'), 'onboarding finished');
  assert.deepEqual(p.errors, []);
  await p.ctx.close();
});

test('keyboard: popover reaches its actions and Escape closes it', async () => {
  const s = await busy();
  const p = await h.page({ snapshot: s, settings: DEFAULT_SETTINGS, connect: connected() }, {});
  await p.goto(h.base + 'popover.html');
  await rendered(p, s.t);
  const walk = await tabWalk(p);
  for (const label of ['Settings', 'Details', 'Ambient', 'Strip']) assert.ok(walk.some((k) => k.includes(label)), `tab reaches ${label}: ${walk.join(', ')}`);
  await p.keyboard.press('Escape');
  assert.ok(await p.evaluate(() => window.__fake.calls.some((c) => c.cmd === 'bh_close')));
  await p.ctx.close();
});

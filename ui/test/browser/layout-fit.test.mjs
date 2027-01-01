// Layout fit at the smallest resizable window size. These are browser measurements, not screenshot comparisons.
import { test, before, after } from 'node:test';
import assert from 'node:assert/strict';
import { start, DEFAULT_SETTINGS, CONNECT, rendered } from '../harness.mjs';
import { SCENARIOS } from '../../src/ui/scenarios.js';

let h;
before(async () => (h = await start()));
after(async () => h && h.close());

function stressSnapshot() {
  const s = structuredClone(SCENARIOS.attention);
  s.demo = false;
  s.agents[1].project_label = 'b'.repeat(200);
  return s;
}

test('details wraps long names and detail text instead of cutting them off', async () => {
  const s = stressSnapshot();
  const settings = { ...DEFAULT_SETTINGS, privacy: { ...DEFAULT_SETTINGS.privacy, project_names: true } };
  const p = await h.page({ snapshot: s, settings, connect: CONNECT, surface: 'details' }, { viewport: { width: 320, height: 320 } });
  await p.goto(h.base + 'details.html');
  await rendered(p, s.t);
  const m = await p.evaluate(() => {
    const row = [...document.querySelectorAll('.d-agents .agent-row')].find((r) => r.textContent.includes('bbbbbbbbbbbbbbbbbbbb'));
    if (!row) return null;
    const one = (sel) => {
      const el = row.querySelector(sel);
      const r = el.getBoundingClientRect();
      return { scrollWidth: el.scrollWidth, clientWidth: el.clientWidth, left: r.left, right: r.right, height: r.height, text: el.textContent.length };
    };
    return { primary: one('.agent-name .primary'), extra: one('.agent-extra'), width: innerWidth };
  });
  assert.ok(m, 'the stress agent row is present');
  for (const part of ['primary', 'extra']) {
    assert.ok(m[part].scrollWidth <= m[part].clientWidth + 1, part + ' is horizontally cut: ' + JSON.stringify(m[part]));
    assert.ok(m[part].right <= m.width + 1, part + ' leaves the window: ' + JSON.stringify(m[part]));
  }
  assert.deepEqual(p.errors, []);
  await p.ctx.close();
});

test('settings controls stay inside the window at 320 px', async () => {
  const p = await h.page({ settings: DEFAULT_SETTINGS, connect: CONNECT, surface: 'settings' }, { viewport: { width: 320, height: 320 } });
  await p.goto(h.base + 'settings.html');
  await p.waitForFunction(() => window.__bhSettings && window.__bhSettings.saved);
  const controls = await p.evaluate(() =>
    ['#c-strip-height', '#c-agents-species-other', '#c-ambient-shortcut', '#c-sound-quiet_hours-start', '#run-setup'].map((sel) => {
      const el = document.querySelector(sel);
      const r = el.getBoundingClientRect();
      return { sel, left: r.left, right: r.right, width: r.width, viewport: innerWidth };
    }),
  );
  for (const c of controls) {
    assert.ok(c.width > 0, c.sel + ' is present');
    assert.ok(c.left >= -1, c.sel + ' starts outside the window: ' + JSON.stringify(c));
    assert.ok(c.right <= c.viewport + 1, c.sel + ' ends outside the window: ' + JSON.stringify(c));
  }
  assert.deepEqual(p.errors, []);
  await p.ctx.close();
});

test('onboarding actions stay inside the window at 320 px', async () => {
  const p = await h.page({ settings: DEFAULT_SETTINGS, connect: CONNECT, onboarded: false, surface: 'settings' }, { viewport: { width: 320, height: 320 } });
  await p.goto(h.base + 'onboarding.html');
  const welcomeButtons = await p.evaluate(() =>
    [...document.querySelectorAll('.ob-foot .btn')].map((el) => {
      const r = el.getBoundingClientRect();
      return { text: el.textContent.trim(), left: r.left, right: r.right, width: r.width, viewport: innerWidth };
    }),
  );
  for (const b of welcomeButtons) assert.ok(b.right <= b.viewport + 1, b.text + ' ends outside the window on welcome: ' + JSON.stringify(b));
  for (let i = 0; i < 6 && !(await p.$('[data-step="choose"]:not([hidden])')); i++) {
    await p.click('#ob-next');
    await p.waitForTimeout(150);
  }
  assert.ok(await p.$('[data-step="choose"]:not([hidden])'), 'reached the choose step');
  const footButtons = () =>
    p.evaluate(() =>
      [...document.querySelectorAll('.ob-foot .btn')].map((el) => {
        const r = el.getBoundingClientRect();
        return { text: el.textContent.trim(), left: r.left, right: r.right, width: r.width, viewport: innerWidth };
      }),
    );
  const buttons = await footButtons();
  assert.ok(buttons.length >= 2, 'the footer actions are present');
  for (const b of buttons) {
    assert.ok(b.left >= -1, b.text + ' starts outside the window: ' + JSON.stringify(b));
    assert.ok(b.right <= b.viewport + 1, b.text + ' ends outside the window: ' + JSON.stringify(b));
  }
  for (let i = 0; i < 8 && !(await p.$('[data-step="strip"]:not([hidden])')); i++) {
    await p.click('#ob-next');
    await p.waitForTimeout(180);
  }
  assert.ok(await p.$('[data-step="strip"]:not([hidden])'), 'reached the strip step');
  const sizes = await p.evaluate(() =>
    [...document.querySelectorAll('.ob-sizes label, .ob-sizes input')].map((el) => {
      const r = el.getBoundingClientRect();
      return { tag: el.tagName, text: el.textContent.trim(), left: r.left, right: r.right, width: r.width, viewport: innerWidth };
    }),
  );
  for (const b of sizes) {
    assert.ok(b.left >= -1, b.tag + ' starts outside the window: ' + JSON.stringify(b));
    assert.ok(b.right <= b.viewport + 1, b.tag + ' ends outside the window: ' + JSON.stringify(b));
  }
  assert.deepEqual(p.errors, []);
  await p.ctx.close();
});

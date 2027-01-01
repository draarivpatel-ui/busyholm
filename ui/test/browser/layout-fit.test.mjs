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


function measureTextCards() {
  const cardSelector = 'dialog.dialog, .group, .ob-promise, .ob-check, .ob-choice label, .ob-file, .ob-coverage li, .ob-status';
  const regionSelector = '.pane, .ob-main, .ob-foot';
  const hidden = (el) => !el || !!el.closest('[hidden], .sr-only') || getComputedStyle(el).display === 'none' || getComputedStyle(el).visibility !== 'visible';
  const path = (el) => {
    const parts = [];
    for (let n = el; n && n !== document.body && parts.length < 5; n = n.parentElement) {
      let p = n.tagName.toLowerCase();
      if (n.id) p += '#' + n.id;
      else if (n.classList.length) p += '.' + [...n.classList].slice(0, 2).join('.');
      parts.unshift(p);
    }
    return parts.join('>');
  };
  const contentBox = (el) => {
    if (el === document.body) return { left: 0, right: innerWidth, label: 'window' };
    const r = el.getBoundingClientRect();
    const cs = getComputedStyle(el);
    return {
      left: r.left + parseFloat(cs.borderLeftWidth) + parseFloat(cs.paddingLeft),
      right: r.right - parseFloat(cs.borderRightWidth) - parseFloat(cs.paddingRight),
      label: path(el),
    };
  };
  const out = [];
  for (const el of document.querySelectorAll('body *')) {
    if (![...el.childNodes].some((n) => n.nodeType === Node.TEXT_NODE && n.textContent.trim()) || hidden(el)) continue;
    const card = el.closest(cardSelector) || el.closest(regionSelector) || document.body;
    if (hidden(card)) continue;
    const box = contentBox(card);
    let r = el.getBoundingClientRect();
    const cs = getComputedStyle(el);
    if (cs.display === 'inline') {
      const range = document.createRange();
      range.selectNodeContents(el);
      const rr = range.getBoundingClientRect();
      if (rr.width) r = rr;
    }
    if (!r.width) continue;
    const overLeft = box.left - r.left;
    const scrollOver = el.clientWidth > 0 && (cs.overflowX === 'visible' || cs.overflowX === 'clip') ? el.scrollWidth - el.clientWidth : 0;
    const overRight = r.right + Math.max(0, scrollOver) - box.right;
    if (overLeft > 1.5 || overRight > 1.5) {
      out.push({
        text: el.textContent.trim().replace(/\s+/g, ' ').slice(0, 90), element: path(el), card: box.label,
        overLeft: +overLeft.toFixed(2), overRight: +overRight.toFixed(2), scrollOver: +scrollOver.toFixed(2),
      });
    }
  }
  return out;
}

async function onboardingThroughSteps(p, width, check) {
  await p.goto(h.base + 'onboarding.html');
  await p.waitForFunction(() => document.documentElement.dataset.obStep === 'welcome');
  for (let i = 0; i < 7; i++) {
    const step = await p.evaluate(() => document.documentElement.dataset.obStep);
    await p.waitForTimeout(120);
    await check(step, width);
    if (i === 6) break;
    await p.click('#ob-next');
    await p.waitForFunction((old) => document.documentElement.dataset.obStep !== old, step, { timeout: 8000 });
  }
}

test('settings text stays inside its card at narrow boundary widths', async () => {
  for (const width of [320, 360, 420, 421, 560]) {
    const p = await h.page({ settings: DEFAULT_SETTINGS, connect: CONNECT, surface: 'settings' }, { viewport: { width, height: 640 } });
    await p.goto(h.base + 'settings.html?noredirect=1');
    await p.waitForFunction(() => window.__bhSettings && window.__bhSettings.saved);
    const bad = await p.evaluate(measureTextCards);
    assert.deepEqual(bad, [], 'settings text overflow at ' + width + ' px');
    assert.deepEqual(p.errors, []);
    await p.ctx.close();
  }
});

test('onboarding text stays inside its card at narrow boundary widths', async () => {
  for (const width of [320, 360, 420, 421, 560]) {
    const p = await h.page({ settings: DEFAULT_SETTINGS, connect: CONNECT, onboarded: false, surface: 'settings' }, { viewport: { width, height: 640 } });
    const failures = [];
    await onboardingThroughSteps(p, width, async (step) => {
      const bad = await p.evaluate(measureTextCards);
      if (bad.length) failures.push({ step, bad });
    });
    assert.deepEqual(failures, [], 'onboarding text overflow at ' + width + ' px');
    assert.deepEqual(p.errors, []);
    await p.ctx.close();
  }
});


function measureSelectsAndSidebar() {
  const hidden = (el) => !el || !!el.closest('[hidden], .sr-only') || getComputedStyle(el).display === 'none' || getComputedStyle(el).visibility !== 'visible';
  const canvas = document.createElement('canvas').getContext('2d');
  const fontOf = (el) => {
    const cs = getComputedStyle(el);
    return `${cs.fontStyle} ${cs.fontWeight} ${cs.fontSize} ${cs.fontFamily}`;
  };
  const selects = [...document.querySelectorAll('select')].flatMap((el) => {
    if (hidden(el)) return [];
    const cs = getComputedStyle(el);
    canvas.font = fontOf(el);
    const text = el.selectedOptions[0] ? el.selectedOptions[0].textContent.trim() : '';
    const width = canvas.measureText(text).width;
    const available = el.clientWidth - parseFloat(cs.paddingLeft) - parseFloat(cs.paddingRight);
    return [{ id: el.id, text, textWidth: +width.toFixed(2), available: +available.toFixed(2), fits: width <= available + 1 }];
  });
  const sidebar = [...document.querySelectorAll('.nav-btn')].map((btn) => {
    const label = [...btn.querySelectorAll('span')].pop();
    const range = document.createRange();
    range.selectNodeContents(label);
    const rects = [...range.getClientRects()].filter((r) => r.width > 0);
    const cs = getComputedStyle(btn);
    const box = btn.getBoundingClientRect();
    const contentRight = box.right - parseFloat(cs.borderRightWidth) - parseFloat(cs.paddingRight);
    const right = rects.length ? Math.max(...rects.map((r) => r.right)) : box.left;
    const lines = new Set(rects.map((r) => r.top.toFixed(1))).size;
    return { text: label.textContent.trim(), lines, right: +right.toFixed(2), contentRight: +contentRight.toFixed(2), fits: lines <= 1 && right <= contentRight + 1 };
  });
  return { selects, sidebar };
}


function measurePreviewPaths() {
  return [...document.querySelectorAll('.ob-check small.ob-path, .ob-file-head code')].flatMap((el) => {
    if (el.closest('[hidden]')) return [];
    const range = document.createRange();
    range.selectNodeContents(el);
    const rects = [...range.getClientRects()].filter((r) => r.width > 0);
    const right = rects.length ? Math.max(...rects.map((r) => r.right)) : el.getBoundingClientRect().right;
    const card = el.closest('.ob-check, .ob-file');
    const cs = getComputedStyle(card);
    const box = card.getBoundingClientRect();
    const contentRight = box.right - parseFloat(cs.borderRightWidth) - parseFloat(cs.paddingRight);
    return [{ text: el.textContent, right: +right.toFixed(2), contentRight: +contentRight.toFixed(2), fits: right <= contentRight + 1 }];
  });
}

test('small switches stay beside their row text below 420 px', async () => {
  for (const width of [320, 360, 420]) {
    const p = await h.page({ settings: DEFAULT_SETTINGS, connect: CONNECT, surface: 'settings' }, { viewport: { width, height: 640 } });
    await p.goto(h.base + 'settings.html?noredirect=1');
    await p.waitForFunction(() => window.__bhSettings && window.__bhSettings.saved);
    const rows = await p.evaluate(() =>
      [...document.querySelectorAll('.row')].flatMap((row) => {
        const text = row.querySelector(':scope > .row-text');
        const control = row.querySelector(':scope > .row-control');
        if (!text || !control || !control.querySelector('.switch') || row.closest('[hidden]')) return [];
        const a = text.getBoundingClientRect();
        const b = control.getBoundingClientRect();
        return [{ title: text.textContent.trim().replace(/\s+/g, ' ').slice(0, 70), sameLine: Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top) > 2, textTop: a.top, controlTop: b.top }];
      }),
    );
    assert.ok(rows.length >= 8, 'switch rows are present');
    for (const row of rows) assert.ok(row.sameLine, width + ' px switch row moved under its text: ' + JSON.stringify(row));
    await p.ctx.close();
  }
});


test('narrow settings menus and sidebar labels remain readable', async () => {
  for (const width of [320, 360, 420]) {
    const p = await h.page({ settings: DEFAULT_SETTINGS, connect: CONNECT, surface: 'settings' }, { viewport: { width, height: 640 } });
    await p.goto(h.base + 'settings.html?noredirect=1');
    await p.waitForFunction(() => window.__bhSettings && window.__bhSettings.saved);
    await p.click('[data-section="notifications"]');
    const m = await p.evaluate(measureSelectsAndSidebar);
    assert.deepEqual(m.selects.filter((x) => !x.fits), [], 'selected menu text does not fit at ' + width + ' px');
    assert.deepEqual(m.sidebar.filter((x) => !x.fits), [], 'sidebar label does not fit at ' + width + ' px');
    assert.deepEqual(p.errors, []);
    await p.ctx.close();
  }
});


test('long hook paths stay inside the first-run cards at 320 px', async () => {
  const connect = JSON.parse(JSON.stringify(CONNECT));
  const base = 'C:\\Users\\Aariv Patel\\AppData\\Roaming\\Busyholm\\agent-configuration\\';
  const names = ['claudecodehookswithaveryverylongunbrokenfilename.json', 'claudecodestatuslinewithaveryverylongunbrokenfilename.json', 'codexhookswithaveryverylongunbrokenfilename.json', 'opencodepluginwithaveryverylongunbrokenfilename.json'];
  connect.parts.forEach((part, i) => { part.path = base + names[i % names.length]; });
  const p = await h.page({ settings: DEFAULT_SETTINGS, connect, onboarded: false, surface: 'settings' }, { viewport: { width: 320, height: 640 } });
  await p.goto(h.base + 'onboarding.html');
  await p.waitForFunction(() => document.documentElement.dataset.obStep === 'welcome');
  await p.click('#ob-next');
  await p.waitForFunction(() => document.documentElement.dataset.obStep === 'choose');
  assert.deepEqual((await p.evaluate(measurePreviewPaths)).filter((x) => !x.fits), [], 'choose path leaves its card');
  await p.click('#ob-next');
  await p.waitForFunction(() => document.documentElement.dataset.obStep === 'preview');
  assert.deepEqual((await p.evaluate(measurePreviewPaths)).filter((x) => !x.fits), [], 'preview path leaves its card');
  assert.deepEqual(p.errors, []);
  await p.ctx.close();
});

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
    ['#c-strip-height', '#c-agents-species-other', '#c-ambient-shortcut', '#c-sound-volume', '#run-setup'].map((sel) => {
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
  const footButtons = () =>
    p.evaluate(() =>
      [...document.querySelectorAll('.ob-foot .btn')].map((el) => {
        const r = el.getBoundingClientRect();
        return { text: el.textContent.trim(), left: r.left, right: r.right, width: r.width, viewport: innerWidth };
      }),
    );
  const assertInside = (items, label) => {
    for (const b of items) {
      assert.ok(b.left >= -1, label + ' starts outside the window: ' + JSON.stringify(b));
      assert.ok(b.right <= b.viewport + 1, label + ' ends outside the window: ' + JSON.stringify(b));
    }
  };
  await p.goto(h.base + 'onboarding.html');
  await p.waitForFunction(() => document.documentElement.dataset.obStep === 'welcome');
  assertInside(await footButtons(), 'welcome action');
  await p.goto(h.base + 'onboarding.html?step=choose');
  await p.waitForFunction(() => document.documentElement.dataset.obStep === 'choose');
  const buttons = await footButtons();
  assert.ok(buttons.length >= 2, 'the footer actions are present');
  assertInside(buttons, 'choose action');
  await p.goto(h.base + 'onboarding.html?step=strip');
  await p.waitForFunction(() => document.documentElement.dataset.obStep === 'strip');
  const sizes = await p.evaluate(() =>
    [...document.querySelectorAll('.ob-sizes label, .ob-sizes input')].map((el) => {
      const r = el.getBoundingClientRect();
      return { tag: el.tagName, text: el.textContent.trim(), left: r.left, right: r.right, width: r.width, viewport: innerWidth };
    }),
  );
  assertInside(sizes, 'strip size choice');
  assert.deepEqual(p.errors, []);
  await p.ctx.close();
});

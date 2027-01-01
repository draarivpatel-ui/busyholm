// Temporary visual layout audit for proof/bus-cut-1. It serves the real built pages, drives them
// with invented core data, saves window-sized screenshots, and records layout measurements.
import { createServer } from 'node:http';
import { readFile, writeFile, mkdir } from 'node:fs/promises';
import { readFileSync } from 'node:fs';
import { join, extname, dirname, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { loadPlaywright } from '../../tools/lib/playwright.mjs';
import { DEMO_SETTINGS, DEMO_WORLD_INPUTS } from '../src/ui/scenarios.js';

const here = dirname(fileURLToPath(import.meta.url));
const UI = join(here, '..');
const REPO = join(UI, '..');
const FAKE = readFileSync(join(UI, 'test', 'fake-core.js'), 'utf8');
const TYPES = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.woff2': 'font/woff2', '.svg': 'image/svg+xml', '.txt': 'text/plain', '.png': 'image/png' };
const T = 1791826800000;
const MIN = 60000;
const HOUR = 3600000;

function arg(name, fallback) {
  const i = process.argv.indexOf('--' + name);
  return i >= 0 && process.argv[i + 1] ? process.argv[i + 1] : fallback;
}
const browserName = arg('browser', 'chromium');
const outDir = resolve(arg('out', join(UI, 'layout-evidence')));
await mkdir(outDir, { recursive: true });

function safeJoin(root, urlPath) {
  const p = resolve(root, '.' + decodeURIComponent(urlPath));
  return p === root || p.startsWith(root + sep) ? p : null;
}
async function readFirst(roots, urlPath) {
  for (const root of roots) {
    const p = safeJoin(root, urlPath);
    if (!p) continue;
    try { return { body: await readFile(p), path: p }; } catch {}
  }
  return null;
}
async function serve() {
  const roots = [join(UI, 'dist'), join(REPO, 'world', 'dist')];
  const server = createServer(async (req, res) => {
    const url = new URL(req.url, 'http://127.0.0.1');
    const found = await readFirst(roots, url.pathname);
    if (!found) {
      res.writeHead(404);
      res.end();
      return;
    }
    res.writeHead(200, {
      'content-type': TYPES[extname(found.path)] || 'application/octet-stream',
      'content-security-policy': "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; worker-src 'self' blob:; connect-src 'self' ipc: http://ipc.localhost",
    });
    res.end(found.body);
  });
  await new Promise((r) => server.listen(0, '127.0.0.1', r));
  return { server, base: `http://127.0.0.1:${server.address().port}/` };
}

const hex = (n) => n.toString(16).padStart(32, '0').slice(-32);
const rootHex = (n) => 'f'.repeat(24) + String(n).padStart(8, '0').slice(-8);
const tools = ['claude', 'codex', 'opencode', 'antigravity', 'gemini', 'cursor', 'aider', 'other'];
const hosts = ['cli', 'desktop', 'vscode', 'ide', 'sdk', 'other'];
const stateCycle = ['needs_you', 'working', 'your_turn', 'error', 'working', 'limited', 'idle', 'unknown'];
const activityCycle = ['shell', 'edit', 'read', 'web', 'delegate', 'other'];
const LONG120 = 'project-' + 'a'.repeat(112);
const LONG200 = 'b'.repeat(200);
const JAPANESE = '東京の長いプロジェクト名前';
const RTL = 'مشروع-جزيرة-طويل-جدا';
const EMOJI = 'island-🚧-bell-🔔-work';
const stressNames = [LONG120, LONG200, JAPANESE, RTL, EMOJI];

function makeAgent(i, stress) {
  const tool = tools[i % tools.length];
  const state = stateCycle[i % stateCycle.length];
  const needs = state === 'needs_you';
  const working = state === 'working';
  const a = {
    id: hex(i + 1),
    tool,
    host: hosts[i % hosts.length],
    ordinal: i + 1,
    parent: null,
    root_id: rootHex((i % 4) + 1),
    account_id: tool === 'claude' || tool === 'codex' ? rootHex(20 + (i % 2)) : null,
    session_id: hex(1000 + i),
    turn_id: hex(2000 + i),
    request_id: needs ? hex(3000 + i) : null,
    state,
    confidence: i % 11 === 0 ? 'inferred' : 'exact',
    since: T - (i + 2) * MIN,
    started_at: T - (i + 30) * MIN,
  };
  if (needs) a.reason = i % 2 === 0 ? 'question' : 'permission';
  if (working) a.activity = activityCycle[i % activityCycle.length];
  if (state === 'limited') a.limited_until = T + 97 * MIN;
  if (stress && i < stressNames.length) a.project_label = stressNames[i];
  return a;
}
function toolStatus(i) {
  const bad = i % 3 === 2;
  return {
    tool: tools[i],
    root_id: rootHex(i + 1),
    presence: i % 4 === 3 ? 'offline' : 'present',
    hooks: bad ? 'missing' : i % 3 === 1 ? 'pending_review' : 'installed',
    coverage: bad ? 'degraded' : 'verified',
    coverage_reason: bad ? (i % 2 ? 'experimental_adapter' : 'hooks_missing') : null,
  };
}
function limitSet() {
  return [
    { provider: 'claude', window: '5h', account_id: rootHex(20), root_id: rootHex(1), used_pct: 96, resets_at: T + 2 * HOUR + 18 * MIN, observed_at: T - MIN, stale: false },
    { provider: 'claude', window: 'weekly', account_id: rootHex(20), root_id: rootHex(1), used_pct: 82, resets_at: T + 52 * HOUR, observed_at: T - MIN, stale: false },
    { provider: 'codex', window: '5h', account_id: rootHex(21), root_id: rootHex(2), used_pct: 7, resets_at: T + 3 * HOUR + 46 * MIN, observed_at: T - 4 * MIN, stale: false },
    { provider: 'codex', window: 'weekly', account_id: rootHex(21), root_id: rootHex(2), used_pct: 100, resets_at: T + 31 * HOUR, observed_at: T - 4 * MIN, stale: true },
  ];
}
function snap(count, stress = false, emptyTools = false) {
  const agents = Array.from({ length: count }, (_, i) => makeAgent(i, stress));
  const waiting = agents.filter((a) => a.state === 'needs_you');
  return {
    schema_version: 2,
    t: T,
    demo: false,
    agents,
    tools: emptyTools ? [] : tools.slice(0, count > 12 ? 8 : 3).map((_, i) => toolStatus(i)),
    limits: count === 0 && emptyTools ? [] : limitSet(),
    attention: { needs_you: waiting.length, oldest_since: waiting.length ? Math.min(...waiting.map((a) => a.since)) : null },
  };
}
function countRow(turns, seconds, sessions) {
  return { turns, interrupted_turns: 0, sessions, working_seconds: seconds, needs_you: 0, errors: 0, recovered: 0, limit_hits: 0, subagent_turns: 0 };
}
function dayKey(offset) {
  return new Date(T + offset * 86400000).toISOString().slice(0, 10);
}
function worldInputs(kind) {
  if (kind === 'zero') {
    return {
      seed: 20261012,
      ledger: { schema_version: 1, privacy: { containsText: false }, seed: 20261012, founded_day: dayKey(0), hooks_first_connected_day: null, days: {}, backfill: null },
      choices: { schema_version: 1, privacy: { containsText: false }, log: [] },
    };
  }
  const w = structuredClone(DEMO_WORLD_INPUTS);
  if (kind === 'stress') {
    w.ledger.backfill = {
      imported_at: T,
      days: {
        [dayKey(-20)]: { claude: countRow(1234567, 90000, 123456), codex: countRow(7654321, 90000, 654321) },
      },
    };
  }
  return w;
}
function settingsFor(kind) {
  const s = structuredClone(DEMO_SETTINGS);
  if (kind === 'stress' || kind === 'names') s.privacy.project_names = true;
  if (kind === 'zero') {
    s.sound.quiet_hours = null;
    s.privacy.project_names = false;
  }
  return s;
}
const baseParts = [
  { part: 'claude_hooks', connected: false, pending_review: false, available: true, path: '/tmp/busyholm-invented/claude-settings.json' },
  { part: 'claude_statusline', connected: false, pending_review: false, available: true, path: '/tmp/busyholm-invented/claude-settings.json' },
  { part: 'codex_hooks', connected: false, pending_review: false, available: true, path: '/tmp/busyholm-invented/codex-hooks.json' },
  { part: 'opencode_plugin', connected: false, pending_review: false, available: false, path: '/tmp/busyholm-invented/opencode-plugin.js' },
];
function connectFor(kind) {
  const parts = structuredClone(baseParts);
  if (kind === 'connected') for (const p of parts) if (p.available) p.connected = true;
  if (kind === 'missing') for (const p of parts) p.available = false;
  if (kind === 'long') {
    for (const p of parts) p.path = '/tmp/busyholm-invented/' + 'very-long-folder-name-'.repeat(6) + p.part + '.json';
    parts[0].connected = false;
  }
  return { parts, any_connected: parts.some((p) => p.connected), shim_available: kind !== 'shim-missing', statusline_usage: false };
}
const snapshots = {
  zero: snap(0, false, true),
  empty: snap(0),
  one: snap(1),
  twelve: snap(12, true),
  many: snap(64, true),
  missing: snap(0),
};
snapshots.missing.tools = [
  { tool: 'claude', root_id: rootHex(1), presence: 'offline', hooks: 'missing', coverage: 'unsupported', coverage_reason: 'os_unsupported' },
  { tool: 'codex', root_id: rootHex(2), presence: 'offline', hooks: 'missing', coverage: 'unsupported', coverage_reason: 'os_unsupported' },
];
snapshots.missing.limits = [];

function bootFor(surface, viewport, dpr, opts = {}) {
  const boot = { surface, os: 'macos', test: { freeze: true, fixed_rect: false } };
  if (surface === 'strip') boot.strip = { supported: true, layer: 'on_top', w: viewport.width, h: viewport.height, scale: dpr };
  else if (surface === 'ambient') boot.strip = null;
  else boot.strip = opts.unsupportedStrip ? { supported: false, reason: 'invented unsupported windowing system' } : { supported: true, layer: 'on_top', w: 1440, h: 112, scale: 1 };
  return boot;
}
function initFor(surface, snapKind, viewport, dpr, opts = {}) {
  const stress = snapKind === 'twelve' || snapKind === 'many';
  return {
    surface,
    snapshot: snapshots[snapKind],
    settings: settingsFor(stress ? 'stress' : snapKind),
    worldInputs: worldInputs(snapKind === 'zero' ? 'zero' : stress ? 'stress' : 'ordinary'),
    connect: connectFor(opts.connect || 'ordinary'),
    onboarded: opts.onboarded ?? true,
    boot: bootFor(surface, viewport, dpr, opts),
    realPreview: opts.realPreview,
  };
}
function selector(el) {
  const parts = [];
  for (let x = el; x && x !== document.body && parts.length < 5; x = x.parentElement) {
    let s = x.tagName.toLowerCase();
    if (x.id) s += '#' + x.id;
    else if (x.className && typeof x.className === 'string') s += '.' + x.className.trim().split(/\s+/).slice(0, 2).join('.');
    parts.unshift(s);
  }
  return parts.join('>');
}
async function measure(page) {
  return page.evaluate(() => {
    const vis = (el) => {
      const cs = getComputedStyle(el);
      const r = el.getBoundingClientRect();
      return cs.visibility !== 'hidden' && cs.display !== 'none' && r.width > 0.5 && r.height > 0.5;
    };
    const sel = (el) => {
      const parts = [];
      for (let x = el; x && x !== document.body && parts.length < 5; x = x.parentElement) {
        let s = x.tagName.toLowerCase();
        if (x.id) s += '#' + x.id;
        else if (x.className && typeof x.className === 'string') s += '.' + x.className.trim().split(/\s+/).slice(0, 2).join('.');
        parts.unshift(s);
      }
      return parts.join('>');
    };
    const directText = (el) => [...el.childNodes].filter((n) => n.nodeType === Node.TEXT_NODE).map((n) => n.textContent.trim()).join(' ').trim();
    const textEls = [...document.querySelectorAll('body *')].filter((el) => vis(el) && !el.closest('.sr-only') && directText(el));
    const clipped = [];
    for (const el of textEls) {
      const cs = getComputedStyle(el);
      const r = el.getBoundingClientRect();
      const xCut = el.scrollWidth > el.clientWidth + 1 && !['visible', 'auto', 'scroll'].includes(cs.overflowX);
      const yCut = el.scrollHeight > el.clientHeight + 1 && !['visible', 'auto', 'scroll'].includes(cs.overflowY);
      if (xCut || yCut) clipped.push({ selector: sel(el), text: el.textContent.trim().slice(0, 180), xCut, yCut, client: [el.clientWidth, el.clientHeight], scroll: [el.scrollWidth, el.scrollHeight], rect: [r.x, r.y, r.width, r.height] });
    }
    const overlaps = [];
    const leaves = textEls.filter((el) => ![...el.children].some((c) => vis(c) && directText(c)));
    for (let i = 0; i < leaves.length; i++) for (let j = i + 1; j < leaves.length; j++) {
      const a = leaves[i], b = leaves[j];
      if (a.contains(b) || b.contains(a)) continue;
      const ar = a.getBoundingClientRect(), br = b.getBoundingClientRect();
      const w = Math.min(ar.right, br.right) - Math.max(ar.left, br.left);
      const h = Math.min(ar.bottom, br.bottom) - Math.max(ar.top, br.top);
      if (w > 2 && h > 2) overlaps.push({ a: sel(a), b: sel(b), at: [a.textContent.trim().slice(0, 60), b.textContent.trim().slice(0, 60)], overlap: [Math.round(w * 10) / 10, Math.round(h * 10) / 10] });
    }
    const scrollers = [];
    const scrollEls = [document.scrollingElement, ...document.querySelectorAll('body *')].filter(Boolean).filter((el) => {
      const cs = getComputedStyle(el);
      return vis(el) && el.scrollHeight > el.clientHeight + 2 && ['auto', 'scroll'].includes(cs.overflowY);
    });
    for (const el of scrollEls) {
      const old = el.scrollTop;
      el.scrollTop = el.scrollHeight;
      const reached = el.scrollTop + el.clientHeight >= el.scrollHeight - 1;
      const er = el.getBoundingClientRect();
      const kids = [...el.children].filter(vis);
      const last = kids[kids.length - 1];
      const lr = last ? last.getBoundingClientRect() : null;
      scrollers.push({ selector: el === document.scrollingElement ? 'document' : sel(el), reached, scroll: [el.scrollWidth, el.scrollHeight], client: [el.clientWidth, el.clientHeight], lastChildInside: !lr || (lr.bottom <= er.bottom + 1 && lr.right <= er.right + 1), lastChild: last ? sel(last) : null });
      el.scrollTop = old;
    }
    const focusables = [...document.querySelectorAll('button, input, select, textarea, a[href], [tabindex]')].filter((el) => !el.disabled && vis(el) && el.tabIndex >= 0);
    const initialControls = focusables.map((el) => {
      const r = el.getBoundingClientRect();
      return { selector: sel(el), text: (el.textContent || el.getAttribute('aria-label') || '').trim().slice(0, 80), outX: r.left < -1 || r.right > innerWidth + 1, fullyInside: r.left >= -1 && r.top >= -1 && r.right <= innerWidth + 1 && r.bottom <= innerHeight + 1, rect: [r.x, r.y, r.width, r.height] };
    });
    const focus = [];
    const active = document.activeElement;
    for (const el of focusables) {
      el.focus();
      el.scrollIntoView({ block: 'nearest', inline: 'nearest' });
      const r = el.getBoundingClientRect();
      focus.push({ selector: sel(el), text: (el.textContent || el.getAttribute('aria-label') || '').trim().slice(0, 80), visibleInViewport: r.bottom > 0 && r.right > 0 && r.top < innerHeight && r.left < innerWidth, fullyInside: r.left >= -1 && r.top >= -1 && r.right <= innerWidth + 1 && r.bottom <= innerHeight + 1, rect: [r.x, r.y, r.width, r.height] });
    }
    if (active && active.focus) active.focus();
    return {
      viewport: [innerWidth, innerHeight], documentSize: [document.documentElement.scrollWidth, document.documentElement.scrollHeight],
      clipped, overlaps: overlaps.slice(0, 40), overlapCount: overlaps.length,
      badFocus: focus.filter((x) => !x.visibleInViewport), partialFocus: focus.filter((x) => x.visibleInViewport && !x.fullyInside),
      initialOutX: initialControls.filter((x) => x.outX),
      badScroll: scrollers.filter((x) => !x.reached || !x.lastChildInside), scrollers: scrollers.length,
      controls: focus.length,
    };
  });
}

const pw = await loadPlaywright();
if (!pw[browserName]) throw new Error('unknown browser ' + browserName);
const browser = await pw[browserName].launch({ headless: true });
const { server, base } = await serve();
const records = [];
let failures = 0;
async function shot(name, surface, snapKind, opts = {}, before) {
  const viewport = opts.viewport || { width: 360, height: 480 };
  const dpr = opts.dpr || 1;
  const ctx = await browser.newContext({ viewport, deviceScaleFactor: dpr, colorScheme: opts.theme || 'light', reducedMotion: 'reduce' });
  const page = await ctx.newPage();
  page.setDefaultTimeout(5000);
  const errors = [];
  page.on('pageerror', (e) => errors.push('pageerror: ' + e.message));
  page.on('console', (m) => { if (m.type() === 'error') errors.push('console: ' + m.text()); });
  const init = initFor(surface, snapKind, viewport, dpr, opts);
  await page.addInitScript(`window.__FAKE_INIT__ = ${JSON.stringify(init)};\n${FAKE}`);
  const file = join(outDir, `${browserName}-${name}.png`);
  try {
    await page.goto(base + surface + '.html' + (opts.query || ''), { waitUntil: 'load' });
    await page.waitForTimeout(surface === 'strip' || surface === 'ambient' ? 1300 : 650);
    if (before) await before(page);
    await page.screenshot({ path: file, fullPage: false });
    const measured = await measure(page);
    records.push({ name, browser: browserName, surface, snapKind, viewport, dpr, theme: opts.theme || 'light', file: file.split(sep).pop(), errors, measured });
    if (errors.length) failures++;
  } catch (e) {
    failures++;
    records.push({ name, browser: browserName, surface, snapKind, viewport, dpr, theme: opts.theme || 'light', file: file.split(sep).pop(), errors: errors.concat('audit: ' + (e && e.message || e)), measured: null });
  } finally {
    await ctx.close().catch(() => {});
  }
}
async function clicks(p, selector, times, pause = 280) {
  for (let i = 0; i < times; i++) {
    await p.click(selector);
    await p.waitForTimeout(pause);
  }
}

// Popover: fixed 360 x 480, key data shapes, both themes and pixel densities.
for (const k of ['zero', 'empty', 'one', 'twelve', 'many', 'missing']) await shot('popover-' + k + '-light-1x', 'popover', k, { viewport: { width: 360, height: 480 }, connect: k === 'missing' ? 'missing' : 'ordinary' });
for (const k of ['zero', 'one', 'twelve', 'many']) await shot('popover-' + k + '-dark-2x', 'popover', k, { viewport: { width: 360, height: 480 }, dpr: 2, theme: 'dark' });

// Details: default 440 x 560 and the 320 x 320 minimum a person can resize to.
for (const k of ['zero', 'empty', 'one', 'twelve', 'many']) await shot('details-' + k + '-light-1x', 'details', k, { viewport: { width: 440, height: 560 } });
for (const k of ['one', 'twelve', 'many']) await shot('details-' + k + '-min-light-1x', 'details', k, { viewport: { width: 320, height: 320 } });
for (const k of ['twelve', 'many']) await shot('details-' + k + '-dark-2x', 'details', k, { viewport: { width: 440, height: 560 }, dpr: 2, theme: 'dark' });
await shot('details-keyboard-end-light-1x', 'details', 'many', { viewport: { width: 320, height: 320 } }, async (p) => {
  await p.focus('.agent-row[tabindex="0"]');
  await p.keyboard.press('End');
  await p.waitForTimeout(200);
});

// Settings sections at the normal size and the minimum size.
for (const section of ['agents', 'strip', 'sky', 'sound', 'notifications', 'ambient', 'privacy', 'other']) {
  await shot('settings-' + section + '-light-1x', 'settings', 'twelve', { viewport: { width: 560, height: 640 }, connect: 'connected' }, async (p) => {
    await p.click(`[data-section="${section}"]`);
    await p.waitForTimeout(250);
  });
}
for (const section of ['agents', 'strip', 'privacy', 'other']) {
  await shot('settings-' + section + '-min-light-1x', 'settings', 'twelve', { viewport: { width: 320, height: 320 }, connect: 'connected' }, async (p) => {
    await p.click(`[data-section="${section}"]`);
    await p.waitForTimeout(250);
  });
}
await shot('settings-strip-control-min-light-1x', 'settings', 'twelve', { viewport: { width: 320, height: 320 }, connect: 'connected' }, async (p) => {
  await p.click('[data-section="strip"]');
  await p.evaluate(() => {
    const pane = document.getElementById('pane');
    const el = document.getElementById('c-strip-height');
    pane.scrollLeft = 0;
    pane.scrollTop = Math.max(0, el.getBoundingClientRect().top - pane.getBoundingClientRect().top + pane.scrollTop - 130);
  });
  await p.waitForTimeout(150);
});
await shot('settings-ambient-control-min-light-1x', 'settings', 'twelve', { viewport: { width: 320, height: 320 }, connect: 'connected' }, async (p) => {
  await p.evaluate(() => {
    const pane = document.getElementById('pane');
    const el = document.getElementById('c-ambient-shortcut');
    pane.scrollLeft = 0;
    pane.scrollTop = Math.max(0, el.getBoundingClientRect().top - pane.getBoundingClientRect().top + pane.scrollTop - 130);
  });
  await p.waitForTimeout(150);
});
await shot('settings-species-control-min-light-1x', 'settings', 'twelve', { viewport: { width: 320, height: 320 }, connect: 'connected' }, async (p) => {
  await p.evaluate(() => {
    const pane = document.getElementById('pane');
    const el = document.getElementById('c-agents-species-other');
    pane.scrollLeft = 0;
    pane.scrollTop = Math.max(0, el.getBoundingClientRect().top - pane.getBoundingClientRect().top + pane.scrollTop - 130);
  });
  await p.waitForTimeout(150);
});
await shot('settings-delete-dialog-min-light-1x', 'settings', 'twelve', { viewport: { width: 320, height: 320 }, connect: 'connected' }, async (p) => {
  await p.click('#delete-everything');
  await p.waitForSelector('dialog[open]');
  await p.waitForTimeout(300);
});
await shot('settings-agents-missing-light-1x', 'settings', 'missing', { viewport: { width: 560, height: 640 }, connect: 'missing' });
await shot('settings-connect-dialog-light-1x', 'settings', 'twelve', { viewport: { width: 560, height: 640 }, connect: 'long' }, async (p) => {
  await p.click('[data-part="claude_hooks"]');
  await p.waitForSelector('dialog[open]');
  await p.waitForTimeout(300);
});
await shot('settings-connect-dialog-min-light-1x', 'settings', 'twelve', { viewport: { width: 320, height: 320 }, connect: 'long' }, async (p) => {
  await p.click('[data-part="claude_hooks"]');
  await p.waitForSelector('dialog[open]');
  await p.waitForTimeout(300);
});
await shot('settings-disconnect-dialog-dark-2x', 'settings', 'twelve', { viewport: { width: 560, height: 640 }, connect: 'connected', dpr: 2, theme: 'dark' }, async (p) => {
  await p.click('#disconnect-all');
  await p.waitForSelector('dialog[open]');
  await p.waitForTimeout(300);
});
await shot('settings-delete-dialog-light-1x', 'settings', 'twelve', { viewport: { width: 560, height: 640 }, connect: 'connected' }, async (p) => {
  await p.click('#delete-everything');
  await p.waitForSelector('dialog[open]');
  await p.waitForTimeout(300);
});
await shot('settings-notices-dialog-light-1x', 'settings', 'twelve', { viewport: { width: 560, height: 640 }, connect: 'connected' }, async (p) => {
  await p.click('#notices-btn');
  await p.waitForSelector('dialog[open]');
  await p.waitForTimeout(300);
});
await shot('settings-error-light-1x', 'settings', 'twelve', { viewport: { width: 560, height: 640 }, connect: 'connected' }, async (p) => {
  await p.evaluate(() => window.__fake.reject('Invented save failure with a long explanation that must wrap and stay readable inside the settings row without pushing its control away.'));
  await p.click('#c-strip-enabled');
  await p.waitForTimeout(450);
  await p.click('[data-section="strip"]');
  await p.waitForTimeout(250);
});

// Onboarding: every step, first start, unsupported strip, normal and minimum size.
const steps = ['welcome', 'choose', 'preview', 'codex', 'backfill', 'strip', 'done'];
for (let i = 0; i < steps.length; i++) {
  await shot('onboarding-' + steps[i] + '-light-1x', 'onboarding', i === 0 ? 'missing' : 'twelve', { viewport: { width: 560, height: 640 }, onboarded: false, connect: i === 0 ? 'missing' : 'ordinary' }, async (p) => clicks(p, '#ob-next', i, 360));
}
for (const step of ['welcome', 'choose', 'preview', 'strip', 'done']) {
  const i = steps.indexOf(step);
  await shot('onboarding-' + step + '-min-light-1x', 'onboarding', 'twelve', { viewport: { width: 320, height: 320 }, onboarded: false }, async (p) => clicks(p, '#ob-next', i, 360));
}
for (const step of ['welcome', 'preview', 'strip']) {
  const i = steps.indexOf(step);
  await shot('onboarding-' + step + '-dark-2x', 'onboarding', 'twelve', { viewport: { width: 560, height: 640 }, onboarded: false, dpr: 2, theme: 'dark' }, async (p) => clicks(p, '#ob-next', i, 360));
}
await shot('onboarding-strip-unsupported-light-1x', 'onboarding', 'twelve', { viewport: { width: 560, height: 640 }, onboarded: false, unsupportedStrip: true }, async (p) => clicks(p, '#ob-next', steps.indexOf('strip'), 360));

// Strip: its three heights, narrow, ordinary and wide displays, zero through 64 agents.
for (const k of ['zero', 'one', 'twelve', 'many']) await shot('strip-' + k + '-1440x112-1x', 'strip', k, { viewport: { width: 1440, height: 112 } });
for (const spec of [{ width: 1440, height: 72 }, { width: 1440, height: 160 }, { width: 720, height: 72 }, { width: 2560, height: 160 }]) {
  await shot(`strip-twelve-${spec.width}x${spec.height}-1x`, 'strip', 'twelve', { viewport: spec });
}
for (const spec of [{ width: 1440, height: 112 }, { width: 2560, height: 160 }]) {
  await shot(`strip-many-${spec.width}x${spec.height}-2x`, 'strip', 'many', { viewport: spec, dpr: 2 });
}

// Ambient: full-screen canvas sizes a monitor can have.
for (const [k, spec, dpr] of [
  ['zero', { width: 1440, height: 900 }, 1],
  ['one', { width: 1440, height: 900 }, 1],
  ['twelve', { width: 1024, height: 640 }, 1],
  ['many', { width: 1920, height: 1080 }, 2],
]) await shot(`ambient-${k}-${spec.width}x${spec.height}-${dpr}x`, 'ambient', k, { viewport: spec, dpr });

const summary = {
  browser: browserName,
  shots: records.length,
  failures,
  clipped: records.flatMap((r) => (r.measured?.clipped || []).map((x) => ({ shot: r.name, ...x }))),
  overlaps: records.flatMap((r) => (r.measured?.overlaps || []).map((x) => ({ shot: r.name, ...x }))),
  badFocus: records.flatMap((r) => (r.measured?.badFocus || []).map((x) => ({ shot: r.name, ...x }))),
  partialFocus: records.flatMap((r) => (r.measured?.partialFocus || []).map((x) => ({ shot: r.name, ...x }))),
  initialOutX: records.flatMap((r) => (r.measured?.initialOutX || []).map((x) => ({ shot: r.name, ...x }))),
  badScroll: records.flatMap((r) => (r.measured?.badScroll || []).map((x) => ({ shot: r.name, ...x }))),
  pageErrors: records.filter((r) => r.errors.length).map((r) => ({ shot: r.name, errors: r.errors })),
};
await writeFile(join(outDir, browserName + '-measurements.json'), JSON.stringify({ summary, records }, null, 2));
await browser.close();
server.close();
console.log(`${browserName}: ${records.length} screenshots, ${summary.clipped.length} clipped text candidates, ${summary.overlapCount || summary.overlaps.length} overlap candidates, ${summary.badFocus.length} bad focus, ${summary.badScroll.length} bad scroll, ${failures} page failures`);
process.exit(failures ? 1 : 0);

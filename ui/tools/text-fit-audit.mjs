// Round-3 narrow-layout evidence: text, menu, path and control measurements with focused screenshots.
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { start, DEFAULT_SETTINGS, CONNECT } from '../test/harness.mjs';

const args = process.argv.slice(2);
const browserName = args[args.indexOf('--browser') + 1] || 'chromium';
const outDir = args[args.indexOf('--out') + 1] || 'text-fit-evidence';
process.env.BH_BROWSER = browserName;
await mkdir(outDir, { recursive: true });

const widths = [320, 360, 420, 421, 560];
const settingsSections = ['agents', 'strip', 'sky', 'sound', 'notifications', 'ambient', 'privacy', 'other'];
const onboardingSteps = ['welcome', 'choose', 'preview', 'codex', 'backfill', 'strip', 'done'];

function pageMeasure() {
  const cardSelector = 'dialog.dialog, .group, .ob-promise, .ob-check, .ob-choice label, .ob-file, .ob-coverage li, .ob-status';
  const regionSelector = '.pane, .ob-main, .ob-foot';
  const hidden = (el) => {
    if (!el || el.closest('[hidden], .sr-only')) return true;
    const cs = getComputedStyle(el);
    return cs.display === 'none' || cs.visibility === 'hidden' || cs.visibility === 'collapse';
  };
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
    const left = r.left + parseFloat(cs.borderLeftWidth) + parseFloat(cs.paddingLeft);
    const right = r.right - parseFloat(cs.borderRightWidth) - parseFloat(cs.paddingRight);
    return { left, right, label: path(el) };
  };
  const hasText = (el) => [...el.childNodes].some((n) => n.nodeType === Node.TEXT_NODE && n.textContent.trim());
  const textOverflows = [];
  for (const el of document.querySelectorAll('body *')) {
    if (!hasText(el) || hidden(el)) continue;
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
      textOverflows.push({
        text: el.textContent.trim().replace(/\s+/g, ' ').slice(0, 100),
        element: path(el),
        card: box.label,
        left: +r.left.toFixed(2), right: +r.right.toFixed(2),
        cardLeft: +box.left.toFixed(2), cardRight: +box.right.toFixed(2),
        overLeft: +overLeft.toFixed(2), overRight: +overRight.toFixed(2), scrollOver: +scrollOver.toFixed(2),
      });
    }
  }
  const rows = [...document.querySelectorAll('.row')].map((row) => {
    const text = row.querySelector(':scope > .row-text');
    const control = row.querySelector(':scope > .row-control');
    const out = { element: path(row), kind: row.classList.contains('row-radios') ? 'radio-group' : 'plain' };
    if (control) {
      const sw = control.querySelector('.switch');
      const range = control.querySelector('.range');
      const select = control.querySelector('select');
      const input = control.querySelector('.text, .time');
      const button = control.querySelector('button');
      out.controlKind = sw ? 'switch' : range ? 'range' : select ? 'select' : input ? 'input' : button ? 'button' : 'other';
      if (text && !hidden(text) && !hidden(control)) {
        const a = text.getBoundingClientRect();
        const b = control.getBoundingClientRect();
        out.sameLine = Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top) > 2;
        out.textRight = +a.right.toFixed(2);
        out.controlLeft = +b.left.toFixed(2);
        out.controlTop = +b.top.toFixed(2);
        out.textTop = +a.top.toFixed(2);
      }
    }
    return out;
  });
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
    const textWidth = canvas.measureText(text).width;
    const available = el.clientWidth - parseFloat(cs.paddingLeft) - parseFloat(cs.paddingRight);
    return [{ id: el.id, text, textWidth: +textWidth.toFixed(2), available: +available.toFixed(2), fits: textWidth <= available + 1 }];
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
  const timeInputs = [...document.querySelectorAll('input.time')].flatMap((el) => {
    if (hidden(el)) return [];
    const r = el.getBoundingClientRect();
    const card = el.closest(cardSelector) || el.closest(regionSelector) || document.body;
    const box = contentBox(card);
    return [{ id: el.id, value: el.value, left: +r.left.toFixed(2), right: +r.right.toFixed(2), width: +r.width.toFixed(2), clientWidth: el.clientWidth, scrollWidth: el.scrollWidth, cardRight: +box.right.toFixed(2), insideCard: r.left >= box.left - 1 && r.right <= box.right + 1 }];
  });
  return { textOverflows, rows, selects, sidebar, timeInputs };
}

async function measurePage(page, surface, width, label, records) {
  const measured = await page.evaluate(pageMeasure);
  records.push({ surface, width, label, ...measured, errors: page.errors.slice() });
  return measured;
}

async function shot(page, name) {
  await page.screenshot({ path: join(outDir, `${browserName}-${name}.png`), fullPage: false });
}

async function waitStep(page, step) {
  await page.waitForFunction((s) => document.documentElement.dataset.obStep === s, step, { timeout: 8000 });
}

async function nextStep(page) {
  const old = await page.evaluate(() => document.documentElement.dataset.obStep);
  await page.click('#ob-next');
  await page.waitForFunction((s) => document.documentElement.dataset.obStep !== s, old, { timeout: 8000 });
  await page.waitForTimeout(120);
}

const h = await start();
const ep = await h.page(null, { viewport: { width: 320, height: 320 } });
const engine = await ep.evaluate(() => ({
  userAgent: navigator.userAgent,
  vendor: navigator.vendor,
  platform: navigator.platform,
  language: navigator.language,
  userAgentData: navigator.userAgentData ? { brands: navigator.userAgentData.brands, platform: navigator.userAgentData.platform } : null,
}));
engine.playwrightVersion = h.browser.version();
await ep.ctx.close();
console.log(`${browserName} engine userAgent: ${engine.userAgent}`);
console.log(`${browserName} browser version: ${engine.playwrightVersion}`);
const records = [];
const shots = [];
try {
  for (const width of widths) {
    const viewport = { width, height: 640 };
    const sp = await h.page({ settings: DEFAULT_SETTINGS, connect: CONNECT, surface: 'settings' }, { viewport });
    await sp.goto(h.base + 'settings.html?noredirect=1');
    await sp.waitForFunction(() => window.__bhSettings && window.__bhSettings.saved);
    await sp.waitForTimeout(160);
    await measurePage(sp, 'settings', width, 'all-sections', records);

    if (width === 320 || width === 421 || width === 560) {
      for (const section of settingsSections) {
        await sp.click(`[data-section="${section}"]`);
        await sp.waitForTimeout(170);
        if (width === 320 && section === 'agents') {
          await sp.evaluate(() => document.querySelector('#c-agents-species-other').scrollIntoView({ block: 'center' }));
          await sp.waitForTimeout(80);
        }
        if (width === 320) await measurePage(sp, 'settings', width, 'nav-' + section, records);
        const name = `r3-settings-${width}-${section}`;
        await shot(sp, name);
        shots.push(name);
      }
    }
    await sp.ctx.close();

    const op = await h.page({ settings: DEFAULT_SETTINGS, connect: CONNECT, onboarded: false, surface: 'settings' }, { viewport });
    await op.goto(h.base + 'onboarding.html');
    await waitStep(op, 'welcome');
    await op.waitForTimeout(120);
    for (let i = 0; i < onboardingSteps.length; i++) {
      const step = onboardingSteps[i];
      await waitStep(op, step);
      await measurePage(op, 'onboarding', width, step, records);
      if (width === 421 || width === 560) {
        const name = `r3-onboarding-${width}-${step}`;
        await shot(op, name);
        shots.push(name);
      }
      if (i < onboardingSteps.length - 1) await nextStep(op);
    }
    await op.ctx.close();
  }

  const quietSettings = structuredClone(DEFAULT_SETTINGS);
  quietSettings.sound.quiet_hours = { start: '22:00', end: '07:00' };
  const qp = await h.page({ settings: quietSettings, connect: CONNECT, surface: 'settings' }, { viewport: { width: 320, height: 640 }, locale: 'en-US' });
  await qp.goto(h.base + 'settings.html?noredirect=1');
  await qp.waitForFunction(() => window.__bhSettings && window.__bhSettings.saved);
  await qp.click('[data-section="sound"]');
  await qp.waitForTimeout(180);
  await measurePage(qp, 'settings', 320, 'quiet-hours-12h', records);
  await shot(qp, 'r3-settings-320-sound-quiet');
  shots.push('r3-settings-320-sound-quiet');
  await qp.ctx.close();

  const longConnect = structuredClone(CONNECT);
  const longBase = 'C:\\Users\\Aariv Patel\\AppData\\Roaming\\Busyholm\\agent-configuration\\';
  const longNames = ['claudecodehookswithaveryverylongunbrokenfilename.json', 'claudecodestatuslinewithaveryverylongunbrokenfilename.json', 'codexhookswithaveryverylongunbrokenfilename.json', 'opencodepluginwithaveryverylongunbrokenfilename.json'];
  longConnect.parts.forEach((part, i) => { part.path = longBase + longNames[i % longNames.length]; });
  const lp = await h.page({ settings: DEFAULT_SETTINGS, connect: longConnect, onboarded: false, surface: 'settings' }, { viewport: { width: 320, height: 640 }, locale: 'en-US' });
  await lp.goto(h.base + 'onboarding.html');
  await waitStep(lp, 'welcome');
  await nextStep(lp);
  await waitStep(lp, 'choose');
  await measurePage(lp, 'onboarding', 320, 'longpath-choose', records);
  await shot(lp, 'r3-onboarding-320-choose-longpath');
  shots.push('r3-onboarding-320-choose-longpath');
  await nextStep(lp);
  await waitStep(lp, 'preview');
  await measurePage(lp, 'onboarding', 320, 'longpath-preview', records);
  await shot(lp, 'r3-onboarding-320-preview-longpath');
  shots.push('r3-onboarding-320-preview-longpath');
  await lp.ctx.close();
} finally {
  await writeFile(join(outDir, browserName + '-text-fit.json'), JSON.stringify({ browser: browserName, engine, widths, records, shots }, null, 2));
  await h.close();
}
const bad = records.flatMap((r) => r.errors.map((e) => ({ surface: r.surface, width: r.width, label: r.label, error: e })));
const count = records.reduce((n, r) => n + r.textOverflows.length, 0);
const selectBad = records.reduce((n, r) => n + (r.selects || []).filter((x) => !x.fits).length, 0);
const sidebarBad = records.reduce((n, r) => n + (r.sidebar || []).filter((x) => !x.fits).length, 0);
console.log(`${browserName}: ${records.length} measurements, ${count} text-overflow records, ${selectBad} bad select values, ${sidebarBad} bad sidebar labels, ${shots.length} screenshots, ${bad.length} page errors`);
if (bad.length) {
  console.error(JSON.stringify(bad, null, 2));
  process.exit(1);
}

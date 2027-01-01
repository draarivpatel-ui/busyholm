// Round-2 narrow-layout evidence: text-to-card measurements, row geometry and focused screenshots.
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { start, DEFAULT_SETTINGS, CONNECT } from '../test/harness.mjs';

const args = process.argv.slice(2);
const browserName = args[args.indexOf('--browser') + 1] || 'chromium';
const outDir = args[args.indexOf('--out') + 1] || 'text-fit-evidence';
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
    if (overLeft > 1.5 || overRight > 1.5 || scrollOver > 1.5) {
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
  return { textOverflows, rows };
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
        const name = `r2-settings-${width}-${section}`;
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
        const name = `r2-onboarding-${width}-${step}`;
        await shot(op, name);
        shots.push(name);
      }
      if (i < onboardingSteps.length - 1) await nextStep(op);
    }
    await op.ctx.close();
  }
} finally {
  await writeFile(join(outDir, browserName + '-text-fit.json'), JSON.stringify({ browser: browserName, widths, records, shots }, null, 2));
  await h.close();
}
const bad = records.flatMap((r) => r.errors.map((e) => ({ surface: r.surface, width: r.width, label: r.label, error: e })));
const count = records.reduce((n, r) => n + r.textOverflows.length, 0);
console.log(`${browserName}: ${records.length} measurements, ${count} text-overflow records, ${shots.length} screenshots, ${bad.length} page errors`);
if (bad.length) {
  console.error(JSON.stringify(bad, null, 2));
  process.exit(1);
}

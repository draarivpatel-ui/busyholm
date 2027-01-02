// Render deterministic postcard PNGs for visual review and browser QA.
// Usage: node tools/build.mjs && node tools/postcard-shots.mjs [outdir] [case,case]
// Needs Playwright (PLAYWRIGHT_PATH, see tools/lib/playwright.mjs). Output PNG bytes come from the
// postcard canvas itself, so files are exactly print size and carry no browser screenshot metadata.
import { loadPlaywright } from '../../../tools/lib/playwright.mjs';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const pagePath = path.join(here, '..', '..', 'dist', 'postcard.html');
const outDir = path.resolve(process.argv[2] ?? path.join(here, '..', 'postcard-captures'));
const only = process.argv[3] ? new Set(process.argv[3].split(',')) : null;

const CASES = [
  { name: 'young-wide-day', qs: 'scenario=young&shape=wide&sky=clock&hour=10&month=9' },
  { name: 'grown-wide-golden', qs: 'scenario=demo&shape=wide&sky=clock&hour=17&month=9' },
  { name: 'grown-wide-night', qs: 'scenario=demo&shape=wide&sky=clock&hour=22&month=9' },
  { name: 'grown-wide-winter', qs: 'scenario=demo&shape=wide&sky=clock&hour=10&month=0' },
  { name: 'grown-wide-rain', qs: 'scenario=demo&shape=wide&hour=16&month=9&weekly=95' },
  { name: 'grown-portrait-golden', qs: 'scenario=demo&shape=portrait&sky=clock&hour=17&month=9' },
  { name: 'long-line-wide', qs: 'scenario=demo&shape=wide&sky=clock&hour=15&month=9&message=A%20little%20island%20grows%20one%20day%20at%20a%20time' },
  { name: 'japanese-portrait', qs: 'scenario=demo&shape=portrait&sky=clock&hour=15&month=9&message=%E3%81%99%E3%81%94%E3%81%84%E5%B3%B6%E3%81%A7%E3%81%99%F0%9F%8F%94%EF%B8%8F' },
  { name: 'emoji-wide', qs: 'scenario=demo&shape=wide&sky=clock&hour=15&month=9&message=%E5%B2%9B%E5%BE%88%E5%A5%BD%20%F0%9F%8C%B1%F0%9F%8F%94%EF%B8%8F%E2%9C%A8%20%E3%81%99%E3%81%94%E3%81%84%E5%B3%B6%E3%81%A7%E3%81%99%20%F0%9F%8C%8A%F0%9F%8C%B2%F0%9F%8C%A4%EF%B8%8F' },
];

function pngChunks(buf) {
  const out = [];
  let pos = 8;
  while (pos + 12 <= buf.length) {
    const len = buf.readUInt32BE(pos);
    const type = buf.subarray(pos + 4, pos + 8).toString('latin1');
    out.push(type);
    pos += 12 + len;
    if (type === 'IEND') break;
  }
  return out;
}

let failures = 0;
const { chromium } = await loadPlaywright().catch((err) => {
  console.error(err.message);
  process.exit(1);
});
await mkdir(outDir, { recursive: true });
const browser = await chromium.launch({ channel: 'chrome', headless: true });
try {
  for (const c of CASES) {
    if (only && !only.has(c.name)) continue;
    const context = await browser.newContext({ viewport: { width: 760, height: 840 }, deviceScaleFactor: 1 });
    const page = await context.newPage();
    const errors = [];
    page.on('pageerror', (e) => errors.push(e.message));
    const url = pathToFileURL(pagePath);
    url.search = c.qs;
    await page.goto(url.href);
    try {
      await page.waitForFunction(() => !!window.__bhPostcard, null, { timeout: 20000 });
      await page.evaluate(() => window.__bhPostcard.ready);
    } catch (e) {
      failures++;
      console.log(`FAIL ${c.name}: never rendered (${e.message.split('\n')[0]})${errors.length ? ' page error ' + errors[0] : ''}`);
      await context.close();
      continue;
    }
    const result = await page.evaluate(() => window.__bhPostcard.pngBase64().then((png) => {
      const c = document.getElementById('card');
      const g = c.getContext('2d');
      const d = g.getImageData(0, 0, c.width, c.height).data;
      let dark = 0, coloured = 0, n = 0, sum = 0, sq = 0;
      for (let i = 0; i < d.length; i += 64) {
        const r = d[i], gg = d[i + 1], b = d[i + 2];
        const lum = 0.2126 * r + 0.7152 * gg + 0.0722 * b;
        if (lum < 140) dark++;
        if (Math.max(r, gg, b) - Math.min(r, gg, b) > 35) coloured++;
        sum += lum; sq += lum * lum; n++;
      }
      const mean = sum / n;
      return { png, info: window.__bhPostcard.info(), pixels: { dark: dark / n, coloured: coloured / n, variance: sq / n - mean * mean } };
    }));
    const buf = Buffer.from(result.png, 'base64');
    const file = path.join(outDir, `${c.name}.png`);
    await writeFile(file, buf);
    const width = buf.readUInt32BE(16);
    const height = buf.readUInt32BE(20);
    const chunks = pngChunks(buf);
    const chunksOk = chunks.every((x) => ['IHDR', 'IDAT', 'IEND'].includes(x));
    const expect = c.qs.includes('shape=portrait') ? [1080, 1350] : [1920, 1080];
    const pixels = result.pixels || { dark: 0, coloured: 0, variance: 0 };
    const rich = buf.length > 500000 && pixels.dark > 0.015 && pixels.coloured > 0.02 && pixels.variance > 25;
    const ok = width === expect[0] && height === expect[1] && chunksOk && rich && !errors.length;
    if (!ok) failures++;
    console.log(`${ok ? 'PASS' : 'FAIL'} ${c.name}: ${width}x${height}, ${(buf.length / 1024).toFixed(0)} KB, dark ${pixels.dark.toFixed(3)}, colour ${pixels.coloured.toFixed(3)}, starts ${(result.info?.starts ?? []).join('/')}, chunks ${[...new Set(chunks)].join('/')}, ${file}`);
    if (errors.length) console.log(`  page errors: ${errors[0]}`);
    await context.close();
  }
} finally {
  await browser.close();
}
process.exit(failures ? 1 : 0);

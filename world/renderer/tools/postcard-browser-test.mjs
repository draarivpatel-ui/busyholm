// Browser QA for the postcard composer: fixed states render at exact print size, the bytes carry
// no ancillary PNG chunks, and text drawn on the card is only the wordmark, month/year and the
// user's own optional line. Uses the project golden-capture style: real Chrome, canvas PNG bytes.
import { loadPlaywright } from '../../../tools/lib/playwright.mjs';
import { dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const pagePath = join(here, '..', '..', 'dist', 'postcard.html');
let failures = 0;
const check = (name, ok, detail) => {
  console.log(`${ok ? 'PASS' : 'FAIL'} ${name}: ${detail}`);
  if (!ok) failures++;
};

function chunks(buf) {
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

const { chromium } = await loadPlaywright().catch((err) => {
  console.error(err.message);
  process.exit(1);
});
const browser = await chromium.launch({ channel: 'chrome', headless: true });
try {
  for (const shape of ['wide', 'portrait']) {
    const context = await browser.newContext({ viewport: { width: 760, height: 850 }, deviceScaleFactor: 1 });
    await context.addInitScript(() => {
      window.__fillTexts = [];
      const orig = CanvasRenderingContext2D.prototype.fillText;
      CanvasRenderingContext2D.prototype.fillText = function (text, x, y, maxWidth) {
        window.__fillTexts.push(String(text));
        return orig.call(this, text, x, y, maxWidth);
      };
    });
    const page = await context.newPage();
    const errors = [];
    page.on('pageerror', (e) => errors.push(e.message));
    const url = pathToFileURL(pagePath);
    url.search = `scenario=demo&privacy=1&shape=${shape}&sky=clock&hour=17&month=9&message=Hello%20island`;
    await page.goto(url.href);
    await page.waitForFunction(() => !!window.__bhPostcard, null, { timeout: 20000 });
    await page.evaluate(() => window.__bhPostcard.ready);
    const result = await page.evaluate(() => window.__bhPostcard.pngBase64().then((png) => ({
      png,
      info: window.__bhPostcard.info(),
      texts: window.__fillTexts,
      label: document.getElementById('card').getAttribute('aria-label'),
    })));
    const buf = Buffer.from(result.png, 'base64');
    const [ew, eh] = shape === 'wide' ? [1920, 1080] : [1080, 1350];
    check(`${shape} exact print size`, buf.readUInt32BE(16) === ew && buf.readUInt32BE(20) === eh, `${buf.readUInt32BE(16)}x${buf.readUInt32BE(20)}`);
    const types = chunks(buf);
    check(`${shape} PNG has only image chunks`, types.every((x) => ['IHDR', 'IDAT', 'IEND'].includes(x)), [...new Set(types)].join('/'));
    const texts = result.texts || [];
    const allowed = new Set(['Busyholm', 'OCT', '2026', 'Hello island']);
    const unexpected = texts.filter((x) => !allowed.has(x));
    check(`${shape} card text is privacy safe`, unexpected.length === 0 && !texts.some((x) => x.includes('BHCANARY')), `texts ${JSON.stringify(texts)}`);
    check(`${shape} canvas has a spoken description`, typeof result.label === 'string' && result.label.includes('Postcard preview of your island'), result.label);
    check(`${shape} no page errors`, errors.length === 0, errors[0] ?? 'none');
    await context.close();
  }
} finally {
  await browser.close();
}
process.exit(failures ? 1 : 0);

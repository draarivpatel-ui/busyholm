import { test, before, after } from 'node:test';
import assert from 'node:assert/strict';
import { start, rendered } from '../harness.mjs';
import { SCENARIOS, DEMO_RUNOUTS } from '../../src/ui/scenarios.js';

async function assertResetLinesFit(page) {
  const rows = await page.evaluate(() => [...document.querySelectorAll('.limit-item')].map((item) => {
    const reset = item.querySelector('.limit-reset');
    const itemBox = item.getBoundingClientRect();
    const resetBox = reset.getBoundingClientRect();
    return {
      text: reset.innerText,
      itemWidth: itemBox.width,
      itemRight: itemBox.right,
      resetWidth: resetBox.width,
      resetScrollWidth: reset.scrollWidth,
      resetRight: resetBox.right,
    };
  }));
  for (const row of rows) {
    assert.ok(row.resetWidth <= row.itemWidth + 1, `reset line wider than its item: ${JSON.stringify(row)}`);
    assert.ok(row.resetScrollWidth <= row.itemWidth + 1, `reset content overflows its item: ${JSON.stringify(row)}`);
    assert.ok(row.resetRight <= row.itemRight + 1, `reset line leaves its item: ${JSON.stringify(row)}`);
  }
}

let h;
before(async () => {
  h = await start();
});
after(async () => h && h.close());

test('details shows the runout and the reset together; popover keeps the short line', async () => {
  const init = { snapshot: SCENARIOS.three, runouts: DEMO_RUNOUTS };
  const details = await h.page({ ...init, surface: 'details' }, { viewport: { width: 440, height: 560 } });
  await details.goto(h.base + 'details.html');
  await rendered(details, SCENARIOS.three.t);
  const detailText = await details.evaluate(() => document.querySelector('#limit-grid').innerText);
  assert.match(detailText, /Runs out about \d{2}:\d{2}, resets \d{2}:\d{2}/);
  await assertResetLinesFit(details);
  assert.deepEqual(details.errors, []);
  await details.ctx.close();

  for (const stress of [
    { width: 320, style: '' },
    { width: 440, style: '.limit-reset { font-size: 22px !important; font-family: monospace !important; letter-spacing: .06em !important; }' },
  ]) {
    const page = await h.page({ ...init, surface: 'details' }, { viewport: { width: stress.width, height: 560 } });
    await page.goto(h.base + 'details.html');
    await rendered(page, SCENARIOS.three.t);
    if (stress.style) await page.addStyleTag({ content: stress.style });
    await assertResetLinesFit(page);
    assert.deepEqual(page.errors, []);
    await page.ctx.close();
  }

  const popover = await h.page({ ...init, surface: 'popover' }, { viewport: { width: 360, height: 480 } });
  await popover.goto(h.base + 'popover.html');
  await rendered(popover, SCENARIOS.three.t);
  const popoverText = await popover.evaluate(() => document.querySelector('#limit-grid').innerText);
  assert.match(popoverText, /Runs out about \d{2}:\d{2}/);
  assert.doesNotMatch(popoverText, /Runs out about \d{2}:\d{2}, resets/);
  assert.deepEqual(popover.errors, []);
  await popover.ctx.close();
});

/** Postcard unit tests: camera coverage, privacy-safe text rules and the fixed print sizes. */
import test from 'node:test';
import assert from 'node:assert/strict';
import { createRenderer } from '../src/index.ts';
import { hamlet, snapshot, agent, T0 } from './helpers.ts';
import { chooseCameraStarts, clampMessage, fallbackGraphemeParts, panelSpecs, panelWorldWidth, postmarkText, POSTCARDS, stampCamera, stampWorldWidth } from '../src/postcard.ts';

function capture() {
  const r = createRenderer({
    surface: 'ambient',
    width: 640,
    height: 480,
    dpr: 1,
    scheduler: 'manual',
    date: () => new Date(T0),
    ambient: { worldScale: 3, panSpeed: 0, resScale: 1, startX: 123, holdCamera: true },
  });
  r.setWorld(hamlet());
  r.setSnapshot(snapshot([
    agent(1, { tool: 'claude', state: 'working', activity: 'edit', project_label: 'BHCANARY_project_name' }),
    agent(2, { tool: 'codex', state: 'needs_you', project_label: 'BHCANARY_agent_folder' }),
  ]));
  r.advance(720);
  const dl = r.captureFrame();
  r.destroy();
  return dl;
}

test('the fixed postcard camera is exact and does not follow alerts', () => {
  const dl = capture();
  assert.equal(Math.round(dl.camX), 123);
  assert.equal(dl.cameraMoving, false);
});

test('a held camera can move exactly for a reused panel renderer', () => {
  const r = createRenderer({
    surface: 'ambient', width: 640, height: 480, dpr: 1, scheduler: 'manual', date: () => new Date(T0),
    ambient: { worldScale: 3, panSpeed: 0, resScale: 1, startX: 123, holdCamera: true },
  });
  r.setWorld(hamlet());
  r.setSnapshot(snapshot([agent(1)]));
  r.advance(720);
  r.setCameraX?.(400);
  assert.equal(Math.round(r.captureFrame().camX), 400);
  r.destroy();
});

test('camera collage covers every structure of a grown island whole in at least one panel', () => {
  const dl = capture();
  const visible = panelWorldWidth('wide');
  const starts = chooseCameraStarts(dl, visible, 4);
  assert.equal(starts.length, 4);
  assert.deepEqual([...starts].sort((a, b) => a - b), starts, 'reading order stays west to east');
  for (const s of dl.layout.structures) {
    const half = s.def.w / 2 + 7;
    const a = s.x - half;
    const b = s.x + half;
    assert.ok(
      starts.some((x) => a >= x && b <= x + visible),
      `${s.kind} at ${s.x} is missing or cut in every panel (${a.toFixed(1)}..${b.toFixed(1)}, starts ${starts.join(',')})`,
    );
  }
});

test('print sizes and panel rectangles stay inside their cards', () => {
  assert.deepEqual([POSTCARDS.wide.width, POSTCARDS.wide.height], [1920, 1080]);
  assert.deepEqual([POSTCARDS.portrait.width, POSTCARDS.portrait.height], [1080, 1350]);
  for (const shape of ['wide', 'portrait'] as const) {
    const spec = POSTCARDS[shape];
    for (const p of panelSpecs(shape, [0, 320, 640, 960])) {
      assert.ok(p.x >= 0 && p.y >= 0 && p.x + p.w <= spec.lw && p.y + p.h <= spec.lh, `${shape} panel outside card`);
    }
    assert.ok(panelWorldWidth(shape) > 300, 'each panel sees a wide piece of the island');
    assert.ok(stampWorldWidth(shape) > 200, 'the stamp crop is scene art, not a tiny icon');
  }
});

test('the optional line is grapheme safe and the postmark has only month and year', () => {
  const family = '👨‍👩‍👧‍👦'.repeat(41);
  const clamped = clampMessage(family);
  assert.equal([...new Intl.Segmenter(undefined, { granularity: 'grapheme' }).segment(clamped)].length, 40);
  assert.ok(!clamped.includes('\n'));
  const long = clampMessage('  abc\tdef\n' + 'x'.repeat(50) + '  ');
  assert.ok(!long.startsWith(' ') && !long.endsWith(' '));
  assert.equal([...new Intl.Segmenter(undefined, { granularity: 'grapheme' }).segment(long)].length, 40);
  assert.deepEqual(fallbackGraphemeParts('👨‍👩‍👧‍👦'), ['👨‍👩‍👧‍👦']);
  assert.deepEqual(fallbackGraphemeParts('🇯🇵e\u03011️⃣'), ['🇯🇵', 'e\u0301', '1️⃣']);
  const [month, year] = postmarkText(new Date(2027, 0, 31, 23, 59));
  assert.equal(month, 'JAN');
  assert.equal(year, '2027');
  assert.ok(!/31|23|59/.test(month + year), 'no day or time in the postmark');
});

test('privacy: invented names in a loaded state are not postcard text inputs', () => {
  const dl = capture();
  const text = JSON.stringify({ starts: chooseCameraStarts(dl, panelWorldWidth('wide'), 4), stamp: stampCamera(dl, stampWorldWidth('wide')) });
  assert.ok(!text.includes('BHCANARY_project_name'));
  assert.ok(!text.includes('BHCANARY_agent_folder'));
  assert.ok(!text.includes('account'));
});

/** The queue at the bell leaves room for the helpers that follow a waiting resident. */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createRenderer } from '../src/index.ts';
import { buildLayout } from '../src/layout.ts';
import type { DebugFrame, Renderer } from '../src/api.ts';
import type { SnapshotAgent } from '../../../contracts/ts/src/types.ts';
import { agent, hamlet, snapshot, hexId, T0 } from './helpers.ts';

const TOOLS = ['claude', 'codex', 'opencode', 'antigravity'] as const;

function setup(): Renderer {
  const r = createRenderer({
    surface: 'strip',
    width: 1440,
    height: 120,
    dpr: 2,
    scheduler: 'manual',
    debug: true,
    date: () => new Date(2026, 9, 12, 16, 0, 0),
  });
  r.setWorld(hamlet());
  return r;
}

function last(r: Renderer): DebugFrame {
  const log = r.debugLog();
  assert.ok(log.length > 0, 'no frame drawn');
  return log[log.length - 1];
}

/**
 * Every waiter stands at the bell in queue order, 13 units behind the figure directly ahead of it
 * (the rope for the first), each helper 11 units behind its waiter and 8 behind the helper before
 * it, and no two figures at the bell stand closer than 8 units.
 */
function expectQueue(f: DebugFrame, rope: number, waiters: { id: string; helpers: string[] }[], n: number): void {
  const at = (id: string) => {
    const d = f.residents.find((x) => x.id === id);
    assert.ok(d, `n=${n}: ${id} is not drawn`);
    return d;
  };
  let aheadX = rope;
  for (let i = 0; i < waiters.length; i++) {
    const w = at(waiters[i].id);
    assert.equal(w.intent, 'alert', `n=${n}: waiter ${i} waits at the bell`);
    assert.equal(w.helper, false, `n=${n}: waiter ${i} is a main resident`);
    if (i === 0) assert.equal(w.x, rope, `n=${n}: the oldest waiter stands at the rope`);
    else assert.equal(aheadX - w.x, 13, `n=${n}: waiter ${i} stands 13 units behind the figure ahead, got ${aheadX - w.x}`);
    let hx = w.x;
    waiters[i].helpers.forEach((hid, k) => {
      const d = at(hid);
      assert.equal(d.intent, 'helper', `n=${n}: helper ${k} of waiter ${i} follows its resident`);
      assert.equal(hx - d.x, k === 0 ? 11 : 8, `n=${n}: helper ${k} of waiter ${i} stands off the figure ahead, got ${hx - d.x}`);
      hx = d.x;
    });
    aheadX = hx;
  }
  const xs = f.residents.map((d) => d.x).sort((a, b) => b - a);
  for (let i = 1; i < xs.length; i++) {
    assert.ok(xs[i - 1] - xs[i] >= 8, `n=${n}: neighbouring figures stand ${xs[i - 1] - xs[i]} units apart, at least 8 expected`);
  }
}

test('the queue leaves room for helpers, with 1 to 8 residents waiting at the bell', () => {
  const rope = buildLayout(hamlet(), 11).bell.rope;
  for (let n = 1; n <= 8; n++) {
    const r = setup();
    const agents: SnapshotAgent[] = [];
    const waiters: { id: string; helpers: string[] }[] = [];
    for (let i = 0; i < n; i++) {
      const id = hexId(100 + i, 'w');
      const tool = TOOLS[i % TOOLS.length];
      // 1, 2, 0, 1, 2, 0, ... helpers, so the first waiter always has one and every count appears
      const h = (i + 1) % 3;
      const helpers: string[] = [];
      agents.push(agent(100 + i, { id, tool, ordinal: i + 1, state: 'needs_you', reason: 'permission', since: T0 - 60000 + i * 1000 }));
      for (let k = 0; k < h; k++) {
        const hid = hexId(200 + i * 10 + k, 'h');
        helpers.push(hid);
        agents.push(agent(200 + i * 10 + k, { id: hid, tool, ordinal: 100 + i * 10 + k, parent: id, state: 'working', activity: 'edit' }));
      }
      waiters.push({ id, helpers });
    }
    r.setSnapshot(snapshot(agents, { t: T0 }));
    r.advance(2000);
    expectQueue(last(r), rope, waiters, n);
    assert.equal(r.errors().length, 0, `n=${n}: no renderer errors`);
    r.destroy();
  }
});

test('a helper alert sends its main resident to the bell, and the queue still leaves room', () => {
  const rope = buildLayout(hamlet(), 11).bell.rope;
  for (let n = 1; n <= 8; n++) {
    const r = setup();
    const agents: SnapshotAgent[] = [];
    const waiters: { id: string; helpers: string[] }[] = [];
    for (let i = 0; i < n; i++) {
      const id = hexId(400 + i, 'p');
      const tool = TOOLS[i % TOOLS.length];
      const hid = hexId(500 + i, 'h');
      // the main resident works on, its helper waits on the user and so sends the resident to the bell
      agents.push(agent(400 + i, { id, tool, ordinal: i + 1, state: 'working', activity: 'edit' }));
      agents.push(agent(500 + i, { id: hid, tool, ordinal: 100 + i, parent: id, state: 'needs_you', reason: 'question', since: T0 - 60000 + i * 1000 }));
      waiters.push({ id, helpers: [hid] });
    }
    r.setSnapshot(snapshot(agents, { t: T0 }));
    r.advance(2000);
    expectQueue(last(r), rope, waiters, n);
    assert.equal(r.errors().length, 0, `n=${n}: no renderer errors`);
    r.destroy();
  }
});

test('a helper that is not drawn takes no room in the queue', () => {
  const r = setup();
  const rope = buildLayout(hamlet(), 11).bell.rope;
  const [first, second] = [hexId(600, 'w'), hexId(601, 'w')];
  const agents: SnapshotAgent[] = [
    agent(600, { id: first, tool: 'claude', ordinal: 1, state: 'needs_you', reason: 'permission', since: T0 - 60000 }),
    agent(601, { id: second, tool: 'codex', ordinal: 2, state: 'needs_you', reason: 'permission', since: T0 - 50000 }),
  ];
  // two helpers are drawn, the first two that came; the ids of the later ones sort before them
  const ids = [9, 8, 1, 2, 3].map((k) => hexId(700 + k, 'h'));
  ids.forEach((id, k) => agents.push(agent(700 + k, { id, tool: 'claude', ordinal: 100 + k, parent: first, state: 'working', activity: 'edit' })));
  r.setSnapshot(snapshot(agents, { t: T0 }));
  r.advance(2000);
  expectQueue(last(r), rope, [{ id: first, helpers: [ids[1], ids[0]] }, { id: second, helpers: [] }], 2);
  r.destroy();
});

test('a long queue stays in the picture, in order', () => {
  const r = setup();
  const rope = buildLayout(hamlet(), 11).bell.rope;
  const agents: SnapshotAgent[] = [];
  const ids: string[] = [];
  for (let i = 0; i < 12; i++) {
    const id = hexId(800 + i, 'w');
    const tool = TOOLS[i % TOOLS.length];
    ids.push(id);
    agents.push(agent(800 + i, { id, tool, ordinal: i + 1, state: 'needs_you', reason: 'permission', since: T0 - 60000 + i * 1000 }));
    for (let k = 0; k < 2; k++) agents.push(agent(900 + i * 2 + k, { id: hexId(900 + i * 2 + k, 'h'), tool, ordinal: 100 + i * 2 + k, parent: id, state: 'working', activity: 'edit' }));
  }
  r.setSnapshot(snapshot(agents, { t: T0 }));
  r.advance(2000);
  const f = last(r);
  const order = ids.filter((id) => f.residents.some((d) => d.id === id));
  assert.ok(order.length >= 9, `${order.length} waiting residents are drawn`);
  const x = (id: string) => f.residents.find((d) => d.id === id)!.x;
  assert.equal(x(order[0]), rope);
  // everybody, helpers too, stands behind the one ahead with room left, and nobody leaves the picture
  const line = order.flatMap((id) => {
    const i = ids.indexOf(id);
    return [id, hexId(900 + i * 2, 'h'), hexId(900 + i * 2 + 1, 'h')];
  });
  for (let i = 1; i < line.length; i++) assert.ok(x(line[i - 1]) - x(line[i]) >= 5, `figure ${i} stands ${x(line[i - 1]) - x(line[i])} units behind the one ahead`);
  assert.ok(x(line[line.length - 1]) > 15.99, `the last one stands at ${x(line[line.length - 1])}`);
  r.destroy();
});

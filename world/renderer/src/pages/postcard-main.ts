/**
 * Postcard preview page. It derives the same World as the strip, makes a short-lived manual
 * renderer for each paper panel at print resolution, and sends only PNG bytes to the shell.
 * No project, account, path or agent text is ever placed on the card.
 */
import { createRenderer, type Renderer, type RendererOptions } from '../browser.ts';
import type { Choices, Ledger, Moment, Settings, Snapshot, World } from '../../../../contracts/ts/src/types.ts';
import { grow } from '../../../grow/src/index.ts';
import { demoTimeline, BASE_DATE, DEMO_SEED } from './demo.ts';
import {
  clampMessage,
  chooseCameraStarts,
  composePostcard,
  panelSpecs,
  stampSpec,
  panelWorldWidth,
  stampCamera,
  stampWorldWidth,
  POSTCARDS,
  POSTCARD_WORLD_SCALE,
  type PanelBitmap,
  type PanelSpec,
  type PostcardShape,
} from '../postcard.ts';

interface WorldInputs {
  seed: number;
  ledger: Ledger;
  choices: Choices;
}
interface Boot {
  surface: string;
  os: string;
  settings: Settings;
  world_inputs?: WorldInputs | null;
  test?: { report?: boolean; postcard_copy?: boolean; postcard_demo?: boolean };
}
interface TauriGlobal {
  core: { invoke(cmd: string, args?: unknown): Promise<unknown> };
  event: { listen(name: string, fn: (e: { payload: unknown }) => void): Promise<() => void> };
}
declare global {
  interface Window {
    __BUSYHOLM_BOOT__?: Boot;
    __TAURI__?: TauriGlobal;
    __bhPostcard?: {
      ready: Promise<void>;
      render(shape?: PostcardShape): Promise<void>;
      pngBase64(): Promise<string>;
      canvasRect(): { x: number; y: number; w: number; h: number };
      info(): unknown;
    };
  }
}

const boot = window.__BUSYHOLM_BOOT__;
const tauri = window.__TAURI__;
const q = new URLSearchParams(location.search);
const card = document.getElementById('card') as HTMLCanvasElement;
const statusEl = document.getElementById('status') as HTMLElement;
const messageEl = document.getElementById('message') as HTMLInputElement;
const saveEl = document.getElementById('save') as HTMLButtonElement;
const copyEl = document.getElementById('copy') as HTMLButtonElement;
const closeEl = document.getElementById('close') as HTMLButtonElement;
const shapeEls = [...document.querySelectorAll<HTMLInputElement>('input[name="shape"]')];

const invoke = (cmd: string, args?: unknown) => (tauri ? tauri.core.invoke(cmd, args) : Promise.reject(new Error('no core connected')));

function worldFrom(inp: unknown): World | null {
  const w = inp as WorldInputs | null;
  if (!w || typeof w.seed !== 'number' || !w.ledger || !w.choices) return null;
  try {
    return grow(w.seed, w.ledger, w.choices);
  } catch (e) {
    console.warn('busyholm postcard: grow() rejected the world inputs', e);
    return null;
  }
}

function emptySnapshot(t: number, demo: boolean): Snapshot {
  return {
    schema_version: 2,
    t,
    demo,
    agents: [],
    tools: [],
    limits: [],
    attention: { needs_you: 0, oldest_since: null },
  };
}

function youngWorld(): World | null {
  try {
    return grow(DEMO_SEED, {
      schema_version: 1,
      privacy: { containsText: false },
      seed: DEMO_SEED,
      founded_day: '2026-10-01',
      hooks_first_connected_day: null,
      days: {},
      backfill: null,
    }, { schema_version: 1, privacy: { containsText: false }, log: [] });
  } catch {
    return null;
  }
}

function firstDemoSnapshot(tl: ReturnType<typeof demoTimeline>): Snapshot {
  const s = [...tl.steps].reverse().find((x) => x.kind === 'snapshot');
  if (!s || s.kind !== 'snapshot') throw new Error('demo has no snapshot');
  return s.snapshot;
}

function tunedSnapshot(s: Snapshot, now: number): Snapshot {
  const out = JSON.parse(JSON.stringify(s)) as Snapshot;
  out.t = now;
  const weekly = q.has('weekly') ? Number(q.get('weekly')) : null;
  const five = q.has('five') ? Number(q.get('five')) : null;
  out.limits = out.limits.map((l) => ({
    ...l,
    used_pct: l.window === 'weekly' && weekly !== null ? weekly : l.window === '5h' && five !== null ? five : l.used_pct,
    observed_at: now - 1000,
    resets_at: now + 2 * 3600000,
    stale: false,
  }));
  return out;
}

function fixedTime(): number {
  if (tauri && !q.has('date') && !q.has('hour') && !q.has('month')) return Date.now();
  let base = q.has('date') ? Number(q.get('date')) : BASE_DATE + 12_000;
  if (!Number.isFinite(base)) base = BASE_DATE + 12_000;
  const d = new Date(base);
  if (q.has('month')) d.setMonth(Math.max(0, Math.min(11, Number(q.get('month')))));
  if (q.has('hour')) {
    d.setHours(Number(q.get('hour')));
    d.setMinutes(20);
    d.setSeconds(0);
    d.setMilliseconds(0);
  }
  return d.getTime();
}

let settings: Settings | undefined = boot?.settings;
let world: World | null = worldFrom(boot?.world_inputs);
let snapshot: Snapshot | null = null;
if (!tauri) {
  const scenario = q.get('scenario') ?? 'demo';
  const tl = demoTimeline({ five: q.has('five') ? Number(q.get('five')) : undefined, weekly: q.has('weekly') ? Number(q.get('weekly')) : undefined });
  world = scenario === 'young' ? youngWorld() : scenario === 'before' ? tl.worlds.before : tl.worlds.after;
  snapshot = scenario === 'young' ? emptySnapshot(BASE_DATE, true) : firstDemoSnapshot(tl);
  if (q.get('privacy') === '1') {
    snapshot = {
      ...snapshot,
      agents: snapshot.agents.map((a, i) => ({ ...a, project_label: `BHCANARY_secret_project_${i}` })),
    };
  }
}
if (tauri && boot?.test?.postcard_demo) {
  // The debug acceptance run proves the expensive grown-island path, not whichever young world its fresh data dir has.
  const tl = demoTimeline();
  world = tl.worlds.after;
  snapshot = firstDemoSnapshot(tl);
}

function reducedMotion(): boolean {
  const mode = settings?.other?.reduced_motion ?? 'follow_os';
  return mode === 'always' || (typeof matchMedia !== 'undefined' && matchMedia('(prefers-reduced-motion: reduce)').matches);
}

function rendererOptions(width: number, height: number, startX: number, now: number, canvasEl: HTMLCanvasElement | null, planeCamera?: { min: number; span: number }): RendererOptions {
  return {
    surface: 'ambient',
    width,
    height,
    dpr: 1,
    maxDpr: 1,
    canvas: canvasEl,
    scheduler: 'manual',
    planeBuildBudgetMs: canvasEl ? 6 : undefined,
    date: () => new Date(now),
    seed: world?.seed ?? DEMO_SEED,
    // A postcard is already still; reduced motion is respected because nothing here animates.
    // Keeping the model in its normal still-frame mode lets weather and natural poses appear.
    reducedMotion: false,
    hemisphere: settings?.sky?.hemisphere ?? (q.get('hemisphere') === 'south' ? 'south' : 'north'),
    skyMode: q.get('sky') === 'clock' ? 'clock_only' : settings?.sky?.mode ?? 'usage_and_clock',
    species: settings?.agents?.species ?? {},
    ambient: {
      worldScale: POSTCARD_WORLD_SCALE,
      groundFrac: 0.7,
      panSpeed: 0,
      resScale: 1,
      startX,
      holdCamera: true,
      celestialWorldLock: true,
      planeCameraMin: planeCamera?.min,
      planeCameraSpan: planeCamera?.span,
    },
  };
}

function applyState(r: Renderer, settle = true): void {
  if (world) r.setWorld(world);
  if (snapshot) r.setSnapshot(snapshot);
  // One short settle for the headless probe: residents are at their planned places and rotating parts have a natural angle.
  if (settle) r.advance(720);
}

function probe(now: number) {
  const r = createRenderer(rendererOptions(640, 480, 0, now, null));
  applyState(r);
  const dl = r.captureFrame();
  r.destroy();
  return dl;
}

interface PanelSession {
  key: string;
  logicalKey: string;
  canvasEl: HTMLCanvasElement;
  renderer: Renderer;
  width: number;
  height: number;
}

/** Collage panels share a size, and the renderer's static paper planes do not depend on the camera.
 * Reusing those planes avoids four copies of the village. Plane jobs run in small pieces with real
 * event-loop yields, so making the print image does not starve the strip on a busy machine. */
function panelSessions(allSpecs: PanelSpec[]) {
  const sessions = new Map<string, PanelSession>();
  const remaining = new Map<string, number>();
  for (const p of allSpecs) {
    const key = `${p.w}x${p.h}`;
    remaining.set(key, (remaining.get(key) ?? 0) + 1);
  }
  const drop = (s: PanelSession) => {
    s.renderer.setVisible(false);
    s.renderer.destroy();
    sessions.delete(s.key);
  };
  const yieldTurn = () => new Promise<void>((resolve) => setTimeout(resolve, 15));
  const finishPlanes = async (r: Renderer): Promise<void> => {
    for (let i = 0; i < 260; i++) {
      if (!(r.work?.() ?? false)) return;
      await yieldTurn();
    }
    throw new Error('the island planes did not finish');
  };
  const render = async (spec: PanelSpec, unit: number, now: number): Promise<PanelBitmap> => {
    const width = Math.max(1, Math.round(spec.w * unit));
    const height = Math.max(1, Math.round(spec.h * unit));
    const key = `${width}x${height}`;
    let s = sessions.get(key);
    if (!s) {
      const canvasEl = document.createElement('canvas');
      canvasEl.width = width;
      canvasEl.height = height;
      const peers = allSpecs.filter((p) => Math.round(p.w * unit) === width && Math.round(p.h * unit) === height);
      const lo = Math.min(...peers.map((p) => p.cameraX));
      const hi = Math.max(...peers.map((p) => p.cameraX));
      const renderer = createRenderer(rendererOptions(width, height, spec.cameraX, now, canvasEl, { min: lo, span: hi - lo }));
      applyState(renderer, false);
      s = { key, logicalKey: `${spec.w}x${spec.h}`, canvasEl, renderer, width, height };
      sessions.set(key, s);
      await finishPlanes(renderer);
    } else {
      s.renderer.setCameraX?.(spec.cameraX);
      await yieldTurn();
    }
    return { canvas: s.canvasEl, width, height };
  };
  const release = (spec: PanelSpec) => {
    const logicalKey = `${spec.w}x${spec.h}`;
    const left = (remaining.get(logicalKey) ?? 1) - 1;
    remaining.set(logicalKey, left);
    if (left > 0) return;
    for (const s of [...sessions.values()]) if (s.logicalKey === logicalKey) drop(s);
  };
  const destroy = () => {
    for (const s of [...sessions.values()]) drop(s);
  };
  return { render, release, destroy };
}

function selectedShape(): PostcardShape {
  return shapeEls.find((x) => x.checked)?.value === 'portrait' ? 'portrait' : 'wide';
}

function setStatus(s: string): void {
  statusEl.textContent = s;
}

let rendering = false;
let queued = false;
let lastInfo: unknown = null;

async function renderNow(): Promise<void> {
  if (rendering) {
    queued = true;
    return;
  }
  rendering = true;
  setStatus('Making the postcard…');
  saveEl.disabled = true;
  copyEl.disabled = true;
  // Let the status paint before the synchronous print-resolution canvas work begins.
  await new Promise((resolve) => setTimeout(resolve, 30));
  try {
    const shape = selectedShape();
    const now = fixedTime();
    if (snapshot) snapshot = tunedSnapshot(snapshot, now);
    const dl = probe(now);
    const widthUnits = panelWorldWidth(shape);
    const starts = chooseCameraStarts(dl, widthUnits, 4);
    const stampX = stampCamera(dl, stampWorldWidth(shape));
    const panels = panelSessions([...panelSpecs(shape, starts), stampSpec(shape, stampX)]);
    try {
      await composePostcard(card, {
        shape,
        message: clampMessage(messageEl.value),
        date: new Date(now),
        seed: world?.seed ?? DEMO_SEED,
        cameraStarts: starts,
        stampCameraX: stampX,
        renderPanel: (p, unit) => panels.render(p, unit, now),
        releasePanel: (p) => panels.release(p),
      });
    } finally {
      panels.destroy();
    }
    const season = String(dl.sky.season);
    const weather = String(dl.sky.weather).replace('_', ' ');
    card.setAttribute('aria-label', `Postcard preview of your island in ${season}, ${weather}.`);
    lastInfo = { shape, width: card.width, height: card.height, starts, stampX, season, weather, memory: 'renderers destroyed' };
    setStatus('Ready.');
  } catch (e) {
    console.error('busyholm postcard render failed', e);
    setStatus('The postcard could not be made. Close this window and try again.');
  } finally {
    saveEl.disabled = false;
    copyEl.disabled = false;
    rendering = false;
    if (queued) {
      queued = false;
      void renderNow();
    }
  }
}

function scheduleRender(): void {
  window.setTimeout(() => void renderNow(), 120);
}

async function pngBase64(): Promise<string> {
  const blob = await new Promise<Blob | null>((resolve) => card.toBlob(resolve, 'image/png'));
  if (!blob) throw new Error('the canvas did not make a PNG');
  const bytes = new Uint8Array(await blob.arrayBuffer());
  let text = '';
  for (let i = 0; i < bytes.length; i += 0x8000) text += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(text);
}

async function save(): Promise<void> {
  saveEl.disabled = true;
  try {
    const path = (await invoke('bh_save_postcard', { png: await pngBase64() })) as string | null;
    setStatus(path ? 'Saved.' : 'Save cancelled.');
  } catch (e) {
    setStatus(e instanceof Error ? e.message : String(e));
  } finally {
    saveEl.disabled = false;
  }
}

async function copy(): Promise<void> {
  copyEl.disabled = true;
  try {
    await invoke('bh_copy_postcard', { png: await pngBase64() });
    setStatus('Copied.');
  } catch (e) {
    setStatus(e instanceof Error ? e.message : String(e));
  } finally {
    copyEl.disabled = false;
  }
}

function close(): void {
  if (tauri) void invoke('bh_close').catch(() => undefined);
  else window.close();
}

async function loadCoreState(): Promise<void> {
  if (!tauri || boot?.test?.postcard_demo) return;
  const on = (name: string, fn: (p: unknown) => void) => tauri.event.listen(name, (e) => fn(e.payload)).catch(() => () => undefined);
  try {
    const s = (await invoke('bh_get_snapshot').catch(() => null)) as Snapshot | null;
    if (s) snapshot = s;
  } catch { /* no snapshot yet */ }
  try {
    const inp = await invoke('bh_get_world_inputs').catch(() => null);
    const w = worldFrom(inp);
    if (w) world = w;
  } catch { /* keep boot world */ }
  void on('bh:snapshot', (p) => {
    snapshot = p as Snapshot;
    scheduleRender();
  });
  void on('bh:world-inputs', (p) => {
    const w = worldFrom(p);
    if (w) {
      world = w;
      scheduleRender();
    }
  });
  void on('bh:settings', (p) => {
    settings = p as Settings;
    scheduleRender();
  });
}

function initialiseControls(): void {
  const initialShape = q.get('shape');
  if (initialShape === 'wide' || initialShape === 'portrait') for (const x of shapeEls) x.checked = x.value === initialShape;
  messageEl.value = clampMessage(q.get('message') ?? '');
  const remembered = (() => {
    try { return localStorage.getItem('busyholm.postcard.shape'); } catch { return null; }
  })();
  if (!initialShape && (remembered === 'portrait' || remembered === 'wide')) for (const x of shapeEls) x.checked = x.value === remembered;
  for (const x of shapeEls) x.addEventListener('change', () => {
    try { localStorage.setItem('busyholm.postcard.shape', selectedShape()); } catch { /* private mode */ }
    scheduleRender();
  });
  messageEl.addEventListener('input', () => {
    const clean = clampMessage(messageEl.value);
    if (clean !== messageEl.value) messageEl.value = clean;
    scheduleRender();
  });
  saveEl.addEventListener('click', () => void save());
  copyEl.addEventListener('click', () => void copy());
  closeEl.addEventListener('click', close);
  addEventListener('keydown', (e) => {
    if (e.key === 'Escape') {
      e.preventDefault();
      close();
    }
  });
  if (!tauri) {
    saveEl.disabled = true;
    copyEl.disabled = true;
    saveEl.title = 'Saving needs the Busyholm app';
    copyEl.title = 'Copying needs the Busyholm app';
  }
}

async function bootPage(): Promise<void> {
  initialiseControls();
  try {
    if ('fonts' in document) {
      await Promise.race([
        document.fonts.load('600 24px Fraunces'),
        new Promise((resolve) => setTimeout(resolve, 900)),
      ]);
    }
  } catch { /* system serif fallback */ }
  await loadCoreState();
  await renderNow();
}

const ready = bootPage();
window.__bhPostcard = {
  ready,
  render: async (shape) => {
    if (shape) for (const x of shapeEls) x.checked = x.value === shape;
    await renderNow();
  },
  pngBase64,
  canvasRect() {
    const b = card.getBoundingClientRect();
    return { x: b.x, y: b.y, w: b.width, h: b.height };
  },
  info: () => lastInfo,
};
if (boot?.test?.postcard_copy && tauri) {
  // Debug-app acceptance hook: render and copy without synthesizing a click (macOS event posting is permission-gated).
  void ready.then(() => copy());
}

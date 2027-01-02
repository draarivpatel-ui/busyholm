/**
 * Save-a-postcard composition. The island panels are rendered by the live renderer into canvases
 * elsewhere; this module owns the fixed print sizes, camera placement, papercut card chrome,
 * postmark, privacy-safe user line and panel layout. Sizes are logical units: the print scale is 4.
 */
import type { DisplayList } from './model.ts';
import { CANON_W } from './layout.ts';
import { tok, mix, css } from '../../art/src/color.ts';
import { Paper, roundRect, type Ctx2D } from '../../art/src/paper.ts';
import { FONTS } from '../../art/src/tokens.ts';

export type PostcardShape = 'wide' | 'portrait';

export interface PostcardSpec {
  shape: PostcardShape;
  width: number;
  height: number;
  /** logical card size; unit = width_px / logical_width */
  lw: number;
  lh: number;
}

export const POSTCARDS: Record<PostcardShape, PostcardSpec> = {
  wide: { shape: 'wide', width: 1920, height: 1080, lw: 480, lh: 270 },
  portrait: { shape: 'portrait', width: 1080, height: 1350, lw: 270, lh: 337.5 },
};

export interface PanelSpec {
  x: number;
  y: number;
  w: number;
  h: number;
  rot: number;
  cameraX: number;
  kind: 'panel' | 'stamp';
}

export interface PanelBitmap {
  canvas: CanvasImageSource;
  width: number;
  height: number;
}

export interface ComposeInput {
  shape: PostcardShape;
  message: string;
  date: Date;
  seed: number;
  cameraStarts: number[];
  stampCameraX: number;
  /** Render one panel at exactly round(w * unit) x round(h * unit) pixels. */
  renderPanel: (p: PanelSpec, unit: number) => Promise<PanelBitmap> | PanelBitmap;
  /** Optional owner cleanup after a panel has been composited synchronously. */
  releasePanel?: (p: PanelSpec) => void;
}

/** Ambient world scale used for postcards: the ambient view's own close papercut scale. */
export const POSTCARD_WORLD_SCALE = 4.2;

export function visibleUnits(w: number, h: number): number {
  return (1080 / POSTCARD_WORLD_SCALE) * (w / h);
}

function panelBoxes(shape: PostcardShape): Omit<PanelSpec, 'cameraX' | 'kind'>[] {
  if (shape === 'wide') {
    const h = 118;
    return [
      { x: 12, y: 14, w: 172, h, rot: -0.35 },
      { x: 190, y: 14, w: 172, h, rot: 0.25 },
      { x: 12, y: 138, w: 172, h, rot: 0.3 },
      { x: 190, y: 138, w: 172, h, rot: -0.25 },
    ];
  }
  return [
    { x: 10, y: 92, w: 124, h: 96, rot: -0.35 },
    { x: 136, y: 92, w: 124, h: 96, rot: 0.25 },
    { x: 10, y: 194, w: 124, h: 96, rot: 0.3 },
    { x: 136, y: 194, w: 124, h: 96, rot: -0.25 },
  ];
}

/** Panel rectangles in reading order: west to east, top row first. */
export function panelSpecs(shape: PostcardShape, starts: number[]): PanelSpec[] {
  return panelBoxes(shape).map((p, i) => ({ ...p, cameraX: starts[i] ?? 0, kind: 'panel' as const }));
}

export function stampSpec(shape: PostcardShape, cameraX: number): PanelSpec {
  return shape === 'wide'
    ? { x: 387, y: 25, w: 66, h: 78, rot: 1.6, cameraX, kind: 'stamp' }
    : { x: 194, y: 16, w: 60, h: 72, rot: 1.6, cameraX, kind: 'stamp' };
}

export function panelWorldWidth(shape: PostcardShape): number {
  const p = panelBoxes(shape)[0];
  return visibleUnits(p.w, p.h);
}

export function stampWorldWidth(shape: PostcardShape): number {
  const s = stampSpec(shape, 0);
  return visibleUnits(s.w, s.h);
}

/** A safe camera for the stamp: the newest built thing, or the bell/campfire on a young island. */
export function stampCamera(dl: DisplayList, widthUnits: number): number {
  const max = Math.max(0, CANON_W - widthUnits);
  const important = dl.layout.structures.filter((s) => s.kind !== 'plot');
  const newest = important[important.length - 1];
  const x = newest?.x ?? dl.layout.bell.x;
  return Math.max(0, Math.min(max, x - widthUnits / 2));
}

interface Interval {
  a: number;
  b: number;
  weight: number;
}

function importantIntervals(dl: DisplayList): Interval[] {
  const out: Interval[] = [];
  for (const s of dl.layout.structures) {
    const half = s.def.w / 2 + 7;
    out.push({ a: s.x - half, b: s.x + half, weight: s.kind === 'plot' ? 2 : 5 });
  }
  for (const d of dl.layout.decorations) out.push({ a: d.x - 18, b: d.x + 18, weight: 2 });
  for (const r of dl.residents) out.push({ a: r.x - 17, b: r.x + 17, weight: r.helper ? 2 : 4 });
  return out;
}

/**
 * Choose overlapping ambient camera windows for the collage. The search is small and deterministic:
 * start from several deterministic spreads, then coordinate-descend in five-unit steps. The cost strongly
 * punishes an important object missing or clipped at a paper edge, lightly punishes duplication,
 * gaps and needless overlap. Trees may crop naturally and are not in the cost.
 */
export function chooseCameraStarts(dl: DisplayList, widthUnits: number, count = 4): number[] {
  const maxStart = Math.max(0, CANON_W - widthUnits);
  if (count <= 1 || maxStart <= 0) return Array.from({ length: count }, () => maxStart / 2);
  const minStep = Math.max(40, widthUnits * 0.34);
  const intervals = importantIntervals(dl);
  const even = Array.from({ length: count }, (_, i) => (maxStart * i) / (count - 1));
  if (!intervals.length) return even.map((x) => Math.round(x));

  const cost = (xs: number[]): number => {
    let c = 0;
    for (const it of intervals) {
      let whole = 0;
      let cut = 0;
      for (const x of xs) {
        const inside = it.a >= x && it.b <= x + widthUnits;
        const touches = it.b > x && it.a < x + widthUnits;
        if (inside) whole++;
        else if (touches) cut++;
      }
      if (!whole) c += 1000 * it.weight + (it.b - it.a) * 5;
      c += cut * 70 * it.weight;
      if (whole > 1) c += (whole - 1) * 7 * it.weight;
    }
    for (let i = 1; i < xs.length; i++) {
      const seam = xs[i] - (xs[i - 1] + widthUnits);
      c += seam >= 0 ? seam * 1.4 : -seam * 0.11;
    }
    c += Math.max(0, -xs[0]) * 2;
    c += Math.max(0, xs[xs.length - 1] + widthUnits - CANON_W) * 2;
    return c;
  };

  const valid = (xs: number[]): boolean => {
    for (let i = 1; i < xs.length; i++) if (xs[i] - xs[i - 1] < minStep) return false;
    return xs.every((x) => x >= 0 && x <= maxStart);
  };

  const normalize = (input: number[]): number[] => {
    const xs = input.slice().sort((a, b) => a - b).map((x) => Math.max(0, Math.min(maxStart, x)));
    for (let i = 1; i < xs.length; i++) xs[i] = Math.max(xs[i], xs[i - 1] + minStep);
    if (xs[xs.length - 1] > maxStart) {
      xs[xs.length - 1] = maxStart;
      for (let i = xs.length - 2; i >= 0; i--) xs[i] = Math.min(xs[i], xs[i + 1] - minStep);
      for (let i = 1; i < xs.length; i++) xs[i] = Math.max(xs[i], xs[i - 1] + minStep);
    }
    return xs;
  };

  const descend = (input: number[]): { xs: number[]; cost: number } => {
    const best = normalize(input);
    let bestCost = cost(best);
    for (let round = 0; round < 16; round++) {
      let moved = false;
      for (let i = 0; i < count; i++) {
        let bestX = best[i];
        for (let d = -140; d <= 140; d += 5) {
          if (!d) continue;
          const trial = best.slice();
          trial[i] = Math.max(0, Math.min(maxStart, best[i] + d));
          if (!valid(trial)) continue;
          const c = cost(trial);
          if (c < bestCost - 0.01) {
            bestCost = c;
            bestX = trial[i];
          }
        }
        if (bestX !== best[i]) {
          best[i] = bestX;
          moved = true;
        }
      }
      if (!moved) break;
    }
    return { xs: best, cost: bestCost };
  };

  // Coordinate descent can park a panel beside empty edge scenery while two important places need
  // overlapping windows. Try a small deterministic set of evenly spread and content-weighted starts.
  const centres = intervals.map((it) => (it.a + it.b) / 2);
  const lo = Math.min(...centres);
  const hi = Math.max(...centres);
  const spanStart = Math.max(0, lo - widthUnits * 0.18);
  const spanEnd = Math.min(maxStart, hi - widthUnits * 0.82);
  const content = spanEnd > spanStart
    ? Array.from({ length: count }, (_, i) => spanStart + ((spanEnd - spanStart) * i) / (count - 1))
    : even;
  let seed = (dl.layout.seed ^ 0x9e3779b9) >>> 0;
  const rnd = () => {
    seed = (seed + 0x6d2b79f5) >>> 0;
    let z = seed;
    z = Math.imul(z ^ (z >>> 15), z | 1);
    z ^= z + Math.imul(z ^ (z >>> 7), z | 61);
    return ((z ^ (z >>> 14)) >>> 0) / 4294967296;
  };
  const candidates = [even, content];
  for (let r = 0; r < 14; r++) {
    candidates.push(even.map((x, i) => {
      const span = Math.min(widthUnits * 0.8, maxStart / Math.max(1, count - 1));
      return x + (rnd() - 0.5) * span + (i === count - 1 ? -rnd() * widthUnits * 0.35 : 0);
    }));
  }
  let best = descend(even);
  for (const c of candidates.slice(1)) {
    const got = descend(c);
    if (got.cost < best.cost - 0.01) best = got;
  }
  return best.xs.map((x) => Math.round(x));
}

/** Small emoji-aware fallback for older WebKit without Intl.Segmenter. It is not the whole UAX #29
 * table, but it keeps combining marks, variation selectors, keycaps, flags and ZWJ families whole. */
export function fallbackGraphemeParts(s: string): string[] {
  const cps = Array.from(s);
  const cpno = (ch: string) => ch.codePointAt(0) ?? 0;
  const combining = (cp: number) =>
    (cp >= 0x0300 && cp <= 0x036f) || (cp >= 0x1ab0 && cp <= 0x1aff) || (cp >= 0x1dc0 && cp <= 0x1dff) ||
    (cp >= 0x20d0 && cp <= 0x20ff) || (cp >= 0xfe20 && cp <= 0xfe2f);
  const joiner = (cp: number) =>
    combining(cp) || (cp >= 0xfe00 && cp <= 0xfe0f) || (cp >= 0xe0100 && cp <= 0xe01ef) ||
    (cp >= 0x1f3fb && cp <= 0x1f3ff) || cp === 0x20e3 || (cp >= 0xe0020 && cp <= 0xe007f);
  const regional = (cp: number) => cp >= 0x1f1e6 && cp <= 0x1f1ff;
  const out: string[] = [];
  for (let i = 0; i < cps.length;) {
    let cluster = cps[i++];
    while (i < cps.length) {
      const cp = cpno(cps[i]);
      if (joiner(cp)) {
        cluster += cps[i++];
        continue;
      }
      if (cp === 0x200d && i + 1 < cps.length) {
        cluster += cps[i] + cps[i + 1];
        i += 2;
        continue;
      }
      const regions = Array.from(cluster).filter((x) => regional(cpno(x))).length;
      if (regional(cp) && regions % 2 === 1) {
        cluster += cps[i++];
        continue;
      }
      break;
    }
    out.push(cluster);
  }
  return out;
}

function graphemeParts(s: string): string[] {
  type Seg = { segment: string };
  const intl = Intl as unknown as { Segmenter?: new (locales?: string, opts?: { granularity: string }) => { segment(s: string): Iterable<Seg> } };
  if (intl.Segmenter) return [...new intl.Segmenter(undefined, { granularity: 'grapheme' }).segment(s)].map((x) => x.segment);
  return fallbackGraphemeParts(s);
}

/** Grapheme-safe clipping of the optional line (emoji and combined marks count as one letter). */
export function clampMessage(s: string, max = 40): string {
  const clean = s.replace(/[\r\n\t]+/g, ' ').replace(/ {2,}/g, ' ').trim();
  return graphemeParts(clean).slice(0, max).join('');
}

/** The subset Fraunces covers Basic Latin only. Use the system face for the whole line otherwise. */
export function messageFont(message: string): string {
  for (const ch of message) {
    const cp = ch.codePointAt(0) ?? 0;
    const ok = (cp >= 0x20 && cp <= 0x7e) || cp === 0x2019 || cp === 0x00b7 || cp === 0x2026;
    if (!ok) return `"Hiragino Sans", "Hiragino Kaku Gothic ProN", "Yu Gothic", "Noto Sans CJK JP", "Noto Sans CJK", ${FONTS.ui}`;
  }
  return FONTS.display;
}

const MONTHS = ['JAN', 'FEB', 'MAR', 'APR', 'MAY', 'JUN', 'JUL', 'AUG', 'SEP', 'OCT', 'NOV', 'DEC'];

/** Month and year only; never a day, hour, minute or exact timestamp. */
export function postmarkText(date: Date): [string, string] {
  return [MONTHS[date.getMonth()] ?? '', String(date.getFullYear())];
}

function inkAlpha(alpha: number): string {
  return css(tok('ink'), alpha);
}

function paperPiece(P: Paper, x: number, y: number, w: number, h: number, r: number, seed: number): Path2D {
  return P.piece(roundRect(x, y, w, h, r), mix(tok('cream'), tok('speciesHighlight'), 0.34), { shadow: 1.25, rim: 0.7, seed });
}

function drawPanel(g: Ctx2D, P: Paper, spec: PanelSpec, img: PanelBitmap, unit: number, seed: number): void {
  g.save();
  g.translate(spec.x + spec.w / 2, spec.y + spec.h / 2);
  g.rotate((spec.rot * Math.PI) / 180);
  g.translate(-spec.w / 2, -spec.h / 2);
  paperPiece(P, -2.4, -2.4, spec.w + 4.8, spec.h + 4.8, 2.4, seed);
  const clip = P.path(roundRect(0, 0, spec.w, spec.h, 1.3), { seed: seed + 1, wobble: 0.45 });
  g.save();
  g.clip(clip);
  g.drawImage(img.canvas, 0, 0, spec.w, spec.h);
  g.restore();
  g.save();
  g.strokeStyle = inkAlpha(0.12);
  g.lineWidth = 0.28;
  g.stroke(clip);
  g.restore();
  g.restore();
  void unit;
}

function drawPerforation(g: Ctx2D, x: number, y: number, w: number, h: number): void {
  g.save();
  g.fillStyle = css(mix(tok('cream'), tok('speciesHighlight'), 0.45), 0.95);
  const step = 4.2;
  const r = 0.9;
  for (let xx = x + 2; xx < x + w - 1; xx += step) {
    for (const yy of [y + 0.7, y + h - 0.7]) {
      g.beginPath();
      g.arc(xx, yy, r, 0, Math.PI * 2);
      g.fill();
    }
  }
  for (let yy = y + 2; yy < y + h - 1; yy += step) {
    for (const xx of [x + 0.7, x + w - 0.7]) {
      g.beginPath();
      g.arc(xx, yy, r, 0, Math.PI * 2);
      g.fill();
    }
  }
  g.restore();
}

function drawStamp(g: Ctx2D, P: Paper, spec: PanelSpec, img: PanelBitmap, seed: number): void {
  g.save();
  g.translate(spec.x + spec.w / 2, spec.y + spec.h / 2);
  g.rotate((spec.rot * Math.PI) / 180);
  g.translate(-spec.w / 2, -spec.h / 2);
  P.piece(roundRect(-2, -2, spec.w + 4, spec.h + 4, 1.6), 'speciesHighlight', { shadow: 1.0, rim: 0.5, seed });
  drawPerforation(g, -2, -2, spec.w + 4, spec.h + 4);
  const clip = P.path(roundRect(2, 2, spec.w - 4, spec.h - 10, 0.8), { seed: seed + 2, wobble: 0.25 });
  g.save();
  g.clip(clip);
  g.drawImage(img.canvas, 2, 2, spec.w - 4, spec.h - 10);
  g.restore();
  g.fillStyle = inkAlpha(0.76);
  g.font = `600 ${spec.h * 0.075}px ${FONTS.display}`;
  g.textAlign = 'center';
  g.textBaseline = 'middle';
  g.fillText('Busyholm', spec.w / 2, spec.h - 4.7);
  g.restore();
}

function drawPostmark(g: Ctx2D, shape: PostcardShape, date: Date): void {
  const [month, year] = postmarkText(date);
  const cx = shape === 'wide' ? 374 : 181;
  const cy = shape === 'wide' ? 47 : 38;
  const r = shape === 'wide' ? 18 : 17;
  g.save();
  g.strokeStyle = inkAlpha(0.48);
  g.fillStyle = inkAlpha(0.58);
  g.lineWidth = 0.75;
  g.beginPath();
  g.arc(cx, cy, r, 0, Math.PI * 2);
  g.stroke();
  g.lineWidth = 0.45;
  g.beginPath();
  g.arc(cx, cy, r - 3.2, 0, Math.PI * 2);
  g.stroke();
  // three cancellation waves run left from the circle, a postmark rather than an underline
  g.lineWidth = 0.65;
  for (let row = -1; row <= 1; row++) {
    g.beginPath();
    const yy = cy + row * 5.2;
    for (let i = 0; i <= 28; i++) {
      const x = cx - r - 31 + i * 1.25;
      const y = yy + Math.sin(i * 0.75) * 1.0;
      if (i === 0) g.moveTo(x, y);
      else g.lineTo(x, y);
    }
    g.stroke();
  }
  g.font = `600 ${shape === 'wide' ? 5.3 : 5}px ${FONTS.display}`;
  g.textAlign = 'center';
  g.textBaseline = 'middle';
  g.fillText(month, cx, cy - 2.3);
  g.fillText(year, cx, cy + 3.4);
  g.restore();
}

function drawMessage(g: Ctx2D, shape: PostcardShape, raw: string): void {
  const message = clampMessage(raw);
  if (!message) return;
  const box = shape === 'wide' ? { x: 368, y: 166, w: 96, h: 72 } : { x: 20, y: 301, w: 230, h: 28 };
  const family = messageFont(message);
  const startSize = shape === 'wide' ? 6.4 : 7.4;
  const maxLines = shape === 'wide' ? 4 : 2;
  const parts = graphemeParts(message);
  const split = (n: number): string[] => {
    const lines: string[] = [];
    let at = 0;
    for (let i = 0; i < n; i++) {
      const left = parts.length - at;
      const rows = n - i;
      const take = Math.ceil(left / rows);
      lines.push(parts.slice(at, at + take).join('').trim());
      at += take;
    }
    return lines.filter(Boolean);
  };
  // Prefer breaks at spaces and choose the least ragged set of lines. A person's short sentence
  // must never be cut through an English word; scripts written without spaces use the grapheme fallback.
  const wordWrap = (n: number): string[] | null => {
    const words = message.split(' ');
    if (words.length < n) return null;
    const width = (a: number, b: number) => g.measureText(words.slice(a, b).join(' ')).width;
    for (let i = 0; i < words.length; i++) if (width(i, i + 1) > box.w) return null;
    const total = width(0, words.length);
    const ideal = total / n;
    const dp: number[][] = Array.from({ length: n + 1 }, () => Array(words.length + 1).fill(Infinity));
    const parent = new Map<string, number>();
    dp[0][0] = 0;
    for (let rows = 1; rows <= n; rows++) {
      for (let end = rows; end <= words.length; end++) {
        for (let start = rows - 1; start < end; start++) {
          if (dp[rows - 1][start] === Infinity) continue;
          const w = width(start, end);
          if (w > box.w) continue;
          const c = dp[rows - 1][start] + (w - ideal) * (w - ideal);
          if (c < dp[rows][end]) {
            dp[rows][end] = c;
            parent.set(`${rows}:${end}`, start);
          }
        }
      }
    }
    if (dp[n][words.length] === Infinity) return null;
    const out: string[] = [];
    let end = words.length;
    for (let rows = n; rows > 0; rows--) {
      const start = parent.get(`${rows}:${end}`);
      if (start === undefined) return null;
      out.unshift(words.slice(start, end).join(' '));
      end = start;
    }
    return out.every(Boolean) ? out : null;
  };
  let lines = [message];
  let size = 2.8;
  outer: for (let trial = startSize; trial >= 2.8; trial -= 0.2) {
    g.font = `600 ${trial}px ${family}`;
    for (let n = 1; n <= Math.min(maxLines, parts.length); n++) {
      const ls = wordWrap(n) ?? split(n);
      if (ls.every((line) => g.measureText(line).width <= box.w)) {
        lines = ls;
        size = trial;
        break outer;
      }
    }
  }
  g.save();
  g.textAlign = 'center';
  g.textBaseline = 'middle';
  g.font = `600 ${size}px ${family}`;
  g.fillStyle = inkAlpha(0.78);
  const lineStep = size * 1.28;
  const y0 = box.y + box.h / 2 - ((lines.length - 1) * lineStep) / 2;
  for (let i = 0; i < lines.length; i++) g.fillText(lines[i], box.x + box.w / 2, y0 + i * lineStep);
  g.restore();
}

/** Compose the final PNG pixels. Every bitmap comes from a fresh renderer panel, never a screenshot. */
export async function composePostcard(out: HTMLCanvasElement, input: ComposeInput): Promise<void> {
  const spec = POSTCARDS[input.shape];
  out.width = spec.width;
  out.height = spec.height;
  const unit = spec.width / spec.lw;
  const g = out.getContext('2d') as Ctx2D;
  g.setTransform(unit, 0, 0, unit, 0, 0);
  g.imageSmoothingEnabled = true;
  g.imageSmoothingQuality = 'high';
  // the card itself: cream stock with a slightly lighter inset sheet, so the border is paper too
  g.fillStyle = css(mix(tok('cream'), tok('woodLight'), 0.08));
  g.fillRect(0, 0, spec.lw, spec.lh);
  const P = new Paper(g, unit, input.seed || 1123);
  P.piece(roundRect(4.2, 4.2, spec.lw - 8.4, spec.lh - 8.4, 2.6), mix(tok('cream'), tok('speciesHighlight'), 0.2), { shadow: 0.55, rim: 0.35, seed: input.seed + 5 });

  const panels = panelSpecs(input.shape, input.cameraStarts);
  for (let i = 0; i < panels.length; i++) {
    const img = await input.renderPanel(panels[i], unit);
    drawPanel(g, P, panels[i], img, unit, input.seed + 31 + i * 17);
    input.releasePanel?.(panels[i]);
  }
  const st = stampSpec(input.shape, input.stampCameraX);
  const stampImg = await input.renderPanel(st, unit);
  drawStamp(g, P, st, stampImg, input.seed + 101);
  input.releasePanel?.(st);
  drawPostmark(g, input.shape, input.date);
  drawMessage(g, input.shape, input.message);
  P.grain(0, 0, spec.lw, spec.lh, 0.18);
}

// A batch of dropped files: where each one is processed, what it's expected
// to save, and how it went. No DOM here, so the tests run it in Node.
import { formatBytes } from "./format.ts";
import { type Category, SERVER_CATEGORIES } from "./media.ts";
import { PHOTOS_ONLY } from "./site.ts";
import type { Basis, Settings } from "./protocol";
import type { JobView, ServerInfo, ServerVerification } from "./server";

/** Where a file is processed: in this browser, by the densify server, or not at all. */
export type Where = "device" | "server" | "none";

export type Status =
  | "detecting"
  | "estimating"
  | "ready"
  | "queued"
  | "uploading"
  | "working"
  | "done"
  | "nogain"
  | "skipped"
  | "failed"
  | "cancelled";

const ENDED = new Set<Status>(["done", "nogain", "skipped", "failed", "cancelled"]);
/** Analyzed (or being analyzed) and not started. */
export const isWaiting = (s: Status) => s === "detecting" || s === "estimating" || s === "ready";
export const isEnded = (s: Status) => ENDED.has(s);
export const isRunning = (s: Status) => !isWaiting(s) && !isEnded(s);

export interface Estimate {
  low: number;
  high: number;
  basis: Basis;
  note: string;
}

export type Quality =
  | { kind: "bit-exact" }
  | { kind: "pixel-exact" }
  | { kind: "ssimulacra2"; score: number }
  | { kind: "vmaf"; score: number; target: number }
  | { kind: "remux" }
  | { kind: "linked" }
  | { kind: "restored"; hashVerified: boolean };

export interface Output {
  name: string;
  size: number;
  /** Made here, and its CRC-32. */
  blob?: Blob;
  crc?: number;
  /** On the server, relative to it. */
  href?: string;
}

export interface Frame {
  at?: number;
  before: string;
  after: string;
}

export interface Part {
  file: File;
  path: string;
}

export interface Item {
  id: number;
  path: string;
  file: File;
  /** The video half of a Live Photo. */
  companion?: Part;
  /** Both halves, for a Live Photo. */
  size: number;
  /** The largest part (each part is uploaded on its own). */
  largest: number;
  /** Seconds, for video. */
  duration?: number;
  category?: Category;
  where?: Where;
  /** Why it isn't processed, or isn't processed here. */
  why?: string;
  estimate?: Estimate;
  status: Status;
  /** The settings it was started with. */
  settings?: Settings;
  /** 0–1 within the current stage, when known. */
  progress?: number;
  stage?: string;
  outputSize?: number;
  outputs?: Output[];
  quality?: Quality;
  method?: string;
  reason?: string;
  notes?: string[];
  ms?: number;
  /** When Start was pressed for it, and when it ended (`performance.now()`). */
  started?: number;
  ended?: number;
  /** Its results were downloaded. */
  saved?: boolean;
  jobId?: string;
  frames?: Frame[];
}

/** What routing needs to know about a file. */
export interface Facts {
  category: Category;
  /** The largest part (each part is uploaded on its own). */
  largest: number;
  /** Seconds, for video. */
  duration?: number;
  estimate?: Estimate;
}

const MODE_NAME = { visual: "visual", exact: "exact" } as const;

/** Decide where a file is processed. `server` is undefined while it's being asked. */
export function route(f: Facts, s: Settings, server: ServerInfo | null | undefined): { where: Where; why?: string } {
  const c = f.category;
  if (c === "unsupported") return { where: "none", why: f.estimate?.note || "not a format densify handles" };
  if (c === "photo" || c === "jxl") return { where: "device" };
  if (c === "live-photo" && s.livePhoto === "keep") return { where: "none", why: "Live Photos are left as they are (keep)" };
  if (c === "motion-photo" && s.motionPhoto === "keep") {
    return { where: "none", why: "Motion Photos are left as they are (keep)" };
  }
  // Not worth uploading: the estimate already says it's kept as it is.
  if (f.estimate?.basis === "kept") return { where: "none", why: f.estimate.note };
  if (server === undefined) return { where: "server", why: "checking for the densify server" };
  if (server === null) {
    return { where: "none", why: PHOTOS_ONLY ? "needs the densify app or CLI on your computer" : "needs the densify server or CLI, and no server answered" };
  }
  if (!server.modes.includes(s.mode)) {
    return {
      where: "none",
      why: `this densify server can't do ${MODE_NAME[s.mode]} mode: its ffmpeg lacks what that needs`,
    };
  }
  if (server.max_upload_bytes != null && f.largest > server.max_upload_bytes) {
    return { where: "none", why: `larger than this server's ${formatBytes(server.max_upload_bytes)} upload limit` };
  }
  const minutes = server.max_video_minutes;
  if ((c === "video" || c === "dolby-vision") && minutes != null && f.duration != null && f.duration > minutes * 60) {
    return { where: "none", why: `longer than this server's ${Math.round(minutes)}-minute limit` };
  }
  return { where: "server" };
}

const BASIS_ORDER: Basis[] = ["measured", "sampled", "typical"];

/** The estimate for two parts processed together (a Live Photo). */
export function combine(a: Estimate, b: Estimate): Estimate {
  const live = [a, b].filter((e) => e.basis !== "kept");
  const basis: Basis =
    live.length === 0 ? "kept" : BASIS_ORDER[Math.max(...live.map((e) => BASIS_ORDER.indexOf(e.basis)))];
  return {
    low: a.low + b.low,
    high: a.high + b.high,
    basis,
    note: [a.note, b.note].filter(Boolean).join("; "),
  };
}

/** A file's estimate, or its own size when it won't be processed. */
function expected(it: Item): { low: number; high: number } {
  if (it.where === "none" || !it.estimate) return { low: it.size, high: it.size };
  return { low: Math.min(it.estimate.low, it.size), high: Math.min(it.estimate.high, it.size) };
}

export interface CategoryRow {
  category: Category;
  files: number;
  bytes: number;
  low: number;
  high: number;
  /** Files still being looked at. */
  pending: number;
  where: Record<Where, number>;
}

/** The analyze step's table: files not started yet, by category. */
export function summarize(items: Item[], order: Category[]): CategoryRow[] {
  const rows = new Map<Category, CategoryRow>();
  for (const it of items) {
    if (!isWaiting(it.status) || !it.category) continue;
    let row = rows.get(it.category);
    if (!row) {
      row = { category: it.category, files: 0, bytes: 0, low: 0, high: 0, pending: 0, where: { device: 0, server: 0, none: 0 } };
      rows.set(it.category, row);
    }
    const e = expected(it);
    row.files++;
    row.bytes += it.size;
    row.low += e.low;
    row.high += e.high;
    if (it.status !== "ready") row.pending++;
    row.where[it.where ?? "device"]++;
  }
  return order.flatMap((c) => rows.get(c) ?? []);
}

/** Totals of a summary; JPEG XL files are restored, not compressed, so they're left out. */
export function totals(rows: CategoryRow[]) {
  const t = { files: 0, bytes: 0, low: 0, high: 0, pending: 0 };
  for (const r of rows) {
    if (r.category === "jxl") continue;
    t.files += r.files;
    t.bytes += r.bytes;
    t.low += r.low;
    t.high += r.high;
    t.pending += r.pending;
  }
  return t;
}

/** What Start would do with the files waiting now. */
export function plan(items: Item[]) {
  const p = { device: 0, server: 0, none: 0, uploadBytes: 0, waiting: 0, pending: 0 };
  for (const it of items) {
    if (!isWaiting(it.status)) continue;
    p.waiting++;
    if (it.status !== "ready") p.pending++;
    const w = it.where ?? "device";
    p[w]++;
    if (w === "server") p.uploadBytes += it.size;
  }
  return p;
}

/** How the started files went. */
export function outcome(items: Item[]) {
  const o = { started: 0, running: 0, done: 0, restored: 0, kept: 0, failed: 0, inBytes: 0, outBytes: 0 };
  for (const it of items) {
    if (isWaiting(it.status)) continue;
    o.started++;
    if (isRunning(it.status)) o.running++;
    else if (it.status === "failed") o.failed++;
    else if (it.status === "done" && it.category === "jxl") o.restored++;
    else if (it.status === "done") {
      o.done++;
      o.inBytes += it.size;
      o.outBytes += it.outputSize ?? it.size;
    } else o.kept++;
  }
  return o;
}

/**
 * Milliseconds left in this run at the pace so far, by file size. Undefined until
 * a file has finished, and with files on the server, which says how far it is.
 */
export function timeLeft(items: Item[], now: number): number | undefined {
  const running = items.filter((it) => isRunning(it.status));
  if (running.length === 0 || running.some((it) => it.where !== "device")) return undefined;
  const since = Math.min(...running.map((it) => it.started ?? now));
  const ran = items.filter((it) => (it.status === "done" || it.status === "nogain") && it.where === "device" && (it.ended ?? 0) > since);
  if (ran.length === 0) return undefined;
  const bytes = (list: Item[]) => list.reduce((sum, it) => sum + it.size, 0);
  const last = Math.max(...ran.map((it) => it.ended!));
  const perByte = (last - since) / bytes(ran);
  const left = bytes(running) * perByte;
  // Time since the last one finished went into the next, up to what one takes.
  return left - Math.min(now - last, left / running.length);
}

/** Results made in this browser that would be lost with the page. */
export const unsaved = (items: Item[]) =>
  items.filter((it) => it.status === "done" && !it.saved && it.outputs?.some((o) => o.blob)).length;

export function qualityOf(v: ServerVerification | undefined): Quality | undefined {
  switch (v?.kind) {
    case "bit_exact":
      return { kind: "bit-exact" };
    case "pixel_exact":
      return { kind: "pixel-exact" };
    case "ssimulacra2":
      return { kind: "ssimulacra2", score: v.score };
    case "vmaf":
      return { kind: "vmaf", score: v.score, target: v.target };
    case "remux":
      return { kind: "remux" };
    case "link_verified":
      return { kind: "linked" };
    default:
      return undefined;
  }
}

/** An item's fields from the server's view of its job. */
export function fromView(v: JobView): Partial<Item> {
  const base: Partial<Item> = { jobId: v.id, notes: v.notes };
  switch (v.status) {
    case "queued":
      return {
        ...base,
        status: "queued",
        stage: v.queue_position ? `queued on the server, number ${v.queue_position}` : "queued on the server",
        progress: undefined,
      };
    case "running":
      return { ...base, status: "working", stage: v.stage ?? "working", progress: v.fraction };
    case "done":
      return {
        ...base,
        status: "done",
        stage: undefined,
        progress: undefined,
        outputSize: v.output_size,
        outputs: (v.outputs ?? []).map((o) => ({ name: o.file_name, size: o.size, href: o.download })),
        quality: qualityOf(v.verification),
        frames: v.frames,
      };
    case "no_gain":
      return {
        ...base,
        status: "nogain",
        stage: undefined,
        outputSize: v.output_size,
        reason: v.message ?? "the result wasn't smaller",
      };
    case "skipped":
    case "failed":
    case "cancelled":
      return {
        ...base,
        status: v.status,
        stage: undefined,
        progress: undefined,
        reason: v.message ?? (v.status === "cancelled" ? "stopped" : undefined),
      };
  }
}

/** Whether a server-side file category needs the server at all. */
export const needsServer = (c: Category) => SERVER_CATEGORIES.has(c);

/**
 * Memory a photo may need, from measured peaks per pixel, rounded up. A JPEG is
 * lighter: exact mode repacks it without decoding, and visual mode at low effort
 * keeps fewer copies. Other formats are always tried losslessly too, which isn't.
 */
export function memoryNeeded(
  task: "compress" | "estimate",
  s: Pick<Settings, "mode" | "effort">,
  { pixels, jpeg }: { pixels: number; jpeg: boolean },
): number {
  // An estimate works on samples, but may have to try exact mode.
  if (task === "estimate") return pixels * (jpeg ? 30 : 60);
  if (!jpeg) return pixels * 115;
  if (s.mode === "exact") return pixels * 30;
  return pixels * (s.effort <= 5 ? 66 : 105);
}

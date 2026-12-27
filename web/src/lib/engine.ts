// Runs a batch: sniffs and estimates dropped files, then compresses photos
// in workers and sends video and phone media to the densify server. It lives
// outside React, one per page kind, so moving between pages doesn't stop it.
import { type Estimate, type Item, type Quality, combine, fromView, isEnded, isRunning, isWaiting, memoryNeeded, route, unsaved } from "./batch";
import type { Picked } from "./collect";
import { type Codec, loadCodec } from "./codec";
import { baseName, outputName } from "./format";
import { findLivePhotos } from "./live";
import { asCategory, countPixels, findMoov, readHead } from "./media";
import { type CodecState, Pool } from "./pool";
import { DEFAULT_SETTINGS, type Basis, type JobResult, type Settings } from "./protocol";
import { type ServerInfo, createJob, deleteJob, downloadResult, downloadZip, upload, watch } from "./server";
import { save, saveZip, zipName } from "./zip";

export interface Decoded {
  width: number;
  height: number;
  rgba: ArrayBuffer;
}

export type Kind = "compress" | "restore";

export interface View {
  items: Item[];
  detecting: number;
  codec: { state: CodecState; reason?: string };
}

/** Header bytes kept for a video, to re-estimate it when settings change. */
interface VideoFacts {
  head: Uint8Array;
  moov: Uint8Array | null;
}

/**
 * Server jobs followed at once, and files uploaded at once. Each holds a
 * connection open, and HTTP/1.1 browsers allow six: one stays free.
 */
const MAX_WATCH = 3;
const MAX_UPLOADS = 2;
/** Files looked at together when they're added. */
const MAX_DETECT = 8;

const kept = (size: number, note: string): Estimate => ({ low: size, high: size, basis: "kept", note });
const message = (e: unknown) => String(e instanceof Error ? e.message : e);

function videoEstimate(c: Codec, v: VideoFacts, size: number, s: Settings) {
  const e = c.estimateVideo(v.moov ?? new Uint8Array(0), v.head, size, s.mode === "exact", s.dolbyVision === "base-layer");
  const out = { category: asCategory(e.category), estimate: { low: e.low, high: e.high, basis: e.basis as Basis, note: e.note } };
  e.free();
  return out;
}

function deviceQuality(r: Extract<JobResult, { status: "done" }>): Quality | undefined {
  switch (r.verification) {
    case "bit-exact":
      return { kind: "bit-exact" };
    case "pixel-exact":
      return { kind: "pixel-exact" };
    case "ssimulacra2":
      return r.score != null ? { kind: "ssimulacra2", score: r.score } : undefined;
    case "restored":
      return { kind: "restored", hashVerified: !!r.hashVerified };
    default:
      return undefined;
  }
}

/** Settings that change what an estimate says. */
const estimateKey = (s: Settings) => [s.mode, s.distance, s.effort, s.motionPhoto, s.dolbyVision, s.livePhoto].join("|");

export class Batch {
  private list: Item[] = [];
  private settings: Settings = DEFAULT_SETTINGS;
  private server: ServerInfo | null | undefined = undefined;
  private codecView: View["codec"] = { state: "idle" };
  private detecting = 0;
  private listener: ((v: View) => void) | null = null;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private estimateTimer: ReturnType<typeof setTimeout> | null = null;

  private pool: Pool | null = null;
  private codec: Codec | null = null;
  private videos = new Map<number, VideoFacts>();
  /** What each photo's memory use depends on, which decides how many run at once. */
  private photos = new Map<number, { pixels: number; jpeg: boolean }>();
  /** Bumped when settings change and at Start: older estimates are ignored. */
  private gen = 0;
  /** Bumped when the batch is cleared or stopped: older uploads give up. */
  private epoch = 0;
  private nextId = 1;
  private taken = new Set<string>();
  private previews = new Map<number, { resolve: (d: Decoded) => void; reject: (e: Error) => void }>();
  private nextPreview = -1;

  private uploads: number[] = [];
  private uploading = 0;
  private abort = new AbortController();
  private toWatch: number[] = [];
  private watching = new Map<number, () => void>();

  constructor(readonly kind: Kind) {}

  /** Show this batch; returns a function that stops showing it (work carries on). */
  attach(listener: (v: View) => void): () => void {
    this.listener = listener;
    listener(this.snapshot());
    return () => {
      if (this.listener === listener) this.listener = null;
    };
  }

  setSettings(s: Settings) {
    const changed = estimateKey(s) !== estimateKey(this.settings);
    this.settings = s;
    this.reroute();
    if (changed && this.codec) {
      if (this.estimateTimer) clearTimeout(this.estimateTimer);
      this.estimateTimer = setTimeout(() => this.reestimate(), 400);
    }
  }

  getSettings() {
    return this.settings;
  }

  setServer(info: ServerInfo | null) {
    this.server = info;
    this.reroute();
  }

  // ---- state

  private snapshot(): View {
    return { items: this.list, detecting: this.detecting, codec: this.codecView };
  }

  private changed() {
    if (this.timer) return;
    this.timer = setTimeout(() => {
      this.timer = null;
      this.guardUnload();
      this.listener?.(this.snapshot());
    }, 50);
  }

  private get(id: number) {
    return this.list.find((it) => it.id === id);
  }

  private set(id: number, p: Partial<Item>) {
    this.list = this.list.map((it) => (it.id === id ? this.routed({ ...it, ...p }) : it));
    this.changed();
  }

  private routed(it: Item): Item {
    if (!isWaiting(it.status) || !it.category) return it;
    if (this.kind === "restore") return it.where === "device" ? it : { ...it, where: "device" };
    const r = route(
      { category: it.category, largest: it.largest, duration: it.duration, estimate: it.estimate },
      this.settings,
      this.server,
    );
    return r.where === it.where && r.why === it.why ? it : { ...it, where: r.where, why: r.why };
  }

  private reroute() {
    this.list = this.list.map((it) => this.routed(it));
    this.changed();
  }

  private unloadGuard = (e: BeforeUnloadEvent) => e.preventDefault();
  private guarded = false;
  private guardUnload() {
    // Results made here are only in this page until they're saved.
    const busy = this.list.some((it) => isRunning(it.status)) || unsaved(this.list) > 0;
    if (busy === this.guarded || typeof window === "undefined") return;
    this.guarded = busy;
    if (busy) window.addEventListener("beforeunload", this.unloadGuard);
    else window.removeEventListener("beforeunload", this.unloadGuard);
  }

  private getPool(): Pool {
    this.pool ??= new Pool(
      Pool.defaultSize(),
      (r) => this.result(r),
      (id) => this.started(id),
      (state, reason) => {
        this.codecView = { state, reason };
        this.changed();
      },
    );
    return this.pool;
  }

  // ---- analyze

  async add(picked: Picked[]) {
    if (picked.length === 0) return;
    const epoch = this.epoch;
    const added: Item[] = picked.map(({ file, path }) => ({
      id: this.nextId++,
      path,
      file,
      size: file.size,
      largest: file.size,
      status: "detecting",
    }));
    this.list = [...this.list, ...added];
    this.detecting += added.length;
    this.changed();

    let c: Codec;
    try {
      c = this.codec ??= await loadCodec();
    } catch (e) {
      if (epoch !== this.epoch) return;
      this.codecView = { state: "failed", reason: message(e) };
      this.detecting -= added.length;
      for (const it of added) this.set(it.id, { status: "ready", category: "unsupported", estimate: kept(it.size, "the codec couldn't load") });
      return;
    }
    if (epoch !== this.epoch) return;

    // A Live Photo's still and video are one file here, as on the server.
    if (this.kind === "compress") {
      const pairs = await findLivePhotos(picked);
      if (epoch !== this.epoch) return;
      const videos = new Set(pairs.map(([, v]) => added[v].id));
      for (const [s, v] of pairs) {
        const [still, video] = [added[s], added[v]];
        this.set(still.id, {
          companion: { file: video.file, path: video.path },
          size: still.size + video.size,
          largest: Math.max(still.size, video.size),
          category: "live-photo",
        });
      }
      this.list = this.list.filter((it) => !videos.has(it.id));
      this.detecting -= videos.size;
    }

    // Mostly waiting for the disk, so several at a time.
    const next = added.values();
    const look = async () => {
      for (const { id } of next) {
        const it = this.get(id);
        if (!it) continue;
        try {
          await this.detect(c, it);
        } catch (e) {
          this.set(id, { status: "ready", category: "unsupported", estimate: kept(it.size, `it couldn't be read (${message(e)})`) });
        }
        if (epoch !== this.epoch) return;
        this.detecting--;
        this.changed();
      }
    };
    await Promise.all(Array.from({ length: MAX_DETECT }, look));
    if (this.kind === "restore" && epoch === this.epoch) this.start();
  }

  private async detect(c: Codec, it: Item) {
    if (it.category === "live-photo" && it.companion) {
      const v = { head: await readHead(it.companion.file), moov: await findMoov(it.companion.file) };
      this.videos.set(it.id, v);
      this.set(it.id, { status: "estimating", duration: v.moov ? c.videoDuration(v.moov) : undefined });
      this.requestEstimate(it.id);
      return;
    }
    const head = await readHead(it.file);
    const category = asCategory(c.detectCategory(head));
    if (this.kind === "restore") {
      if (category === "jxl") this.set(it.id, { status: "ready", category });
      else this.set(it.id, { status: "skipped", category, where: "none", reason: "not a JPEG XL file: compress it on the Compress page" });
      return;
    }
    if (category === "video") {
      const v = { head, moov: await findMoov(it.file) };
      this.videos.set(it.id, v);
      const e = videoEstimate(c, v, it.size, this.settings);
      this.set(it.id, { status: "ready", ...e, duration: v.moov ? c.videoDuration(v.moov) : undefined });
    } else if (category === "jxl") {
      this.set(it.id, { status: "ready", category, estimate: kept(it.size, "restored to its original JPEG") });
    } else if (category === "unsupported") {
      this.set(it.id, { status: "ready", category, estimate: kept(it.size, "not a format densify handles") });
    } else {
      this.photos.set(it.id, { pixels: await countPixels(it.file), jpeg: head[0] === 0xff && head[1] === 0xd8 });
      this.set(it.id, { status: "estimating", category });
      this.requestEstimate(it.id);
    }
  }

  private photo(it: Item) {
    return this.photos.get(it.id) ?? { pixels: it.file.size * 2, jpeg: false };
  }

  private requestEstimate(id: number) {
    const it = this.get(id);
    if (!it) return;
    const gen = this.gen;
    const settings = this.settings;
    this.getPool().add({ id, file: it.file, memory: memoryNeeded("estimate", settings, this.photo(it)), make: (bytes) => ({ task: "estimate", id, gen, bytes, settings }) });
  }

  private companionEstimate(it: Item): Estimate {
    const size = it.companion?.file.size ?? 0;
    const v = this.videos.get(it.id);
    if (this.settings.livePhoto === "still-only") return kept(size, "video left out (photo only)");
    if (!v || !this.codec) return kept(size, "");
    return videoEstimate(this.codec, v, size, this.settings).estimate;
  }

  private reestimate() {
    const c = this.codec;
    if (!c) return;
    this.gen++;
    const waiting = this.list.filter((it) => (it.status === "ready" || it.status === "estimating") && it.category);
    const ids = new Set(waiting.map((it) => it.id));
    this.pool?.cancelQueued((id) => ids.has(id));
    for (const it of waiting) {
      const v = this.videos.get(it.id);
      if ((it.category === "video" || it.category === "dolby-vision") && v) {
        this.set(it.id, { status: "ready", ...videoEstimate(c, v, it.size, this.settings) });
      } else if (it.category !== "jxl" && it.category !== "unsupported") {
        this.set(it.id, { status: "estimating" });
        this.requestEstimate(it.id);
      }
    }
  }

  // ---- run

  start() {
    this.gen++;
    const settings = this.settings;
    const ids = this.list.filter((it) => it.status === "ready" || it.status === "estimating").map((it) => it.id);
    const starting = new Set(ids);
    const started = performance.now();
    this.pool?.cancelQueued((id) => starting.has(id));
    // Estimates still running would only hold up the real work.
    this.pool?.abandon((id) => starting.has(id));
    for (const id of ids) {
      const it = this.routed(this.get(id)!);
      if (it.where === "none") {
        this.set(id, { status: "skipped", where: "none", reason: it.why, settings });
      } else if (it.where === "device") {
        this.set(id, { status: "queued", where: "device", settings, started });
        this.getPool().add({ id, file: it.file, memory: memoryNeeded("compress", settings, this.photo(it)), make: (bytes) => ({ task: "compress", id, bytes, settings }) });
      } else {
        this.set(id, { status: "queued", where: "server", stage: "waiting to upload", settings, started });
        this.uploads.push(id);
      }
    }
    void this.pumpUploads();
  }

  private started(id: number) {
    const it = this.get(id);
    if (it?.status === "queued" && it.where === "device") this.set(id, { status: "working" });
  }

  private result(r: JobResult) {
    if (r.id < 0) {
      const p = this.previews.get(r.id);
      this.previews.delete(r.id);
      if (r.status === "preview") p?.resolve({ width: r.width, height: r.height, rgba: r.rgba });
      else p?.reject(new Error(r.status === "failed" || r.status === "skipped" ? r.reason : "no preview"));
      return;
    }
    const it = this.get(r.id);
    if (!it) return;

    if (isWaiting(it.status)) {
      if (r.status === "estimate") {
        if (r.gen !== this.gen) return;
        let estimate: Estimate = { low: r.low, high: r.high, basis: r.basis, note: r.note };
        let category = asCategory(r.category);
        if (it.category === "live-photo") {
          category = "live-photo";
          estimate = combine(estimate, this.companionEstimate(it));
        }
        this.set(r.id, { status: "ready", category, estimate });
      } else if (r.status === "failed") {
        this.set(r.id, { status: "ready", estimate: kept(it.size, `couldn't estimate: ${r.reason}`) });
      }
      return;
    }
    if (it.status !== "queued" && it.status !== "working") return;

    switch (r.status) {
      case "done": {
        const name = outputName(it.path, r.ext, this.taken);
        this.taken.add(name);
        const blob = new Blob([r.data], { type: r.ext === "jpg" ? "image/jpeg" : "image/jxl" });
        this.set(r.id, {
          status: "done",
          outputSize: r.data.byteLength,
          outputs: [{ name, size: r.data.byteLength, blob, crc: r.crc }],
          method: r.method,
          quality: deviceQuality(r),
          ms: r.ms,
          ended: performance.now(),
        });
        break;
      }
      case "nogain":
        this.set(r.id, { status: "nogain", outputSize: r.outputSize, ms: r.ms, ended: performance.now() });
        break;
      case "skipped":
      case "failed": {
        // Only the whole file shows a Motion Photo: it goes to the server instead.
        if (r.status === "skipped" && r.category === "motion-photo") {
          const next = this.routed({ ...it, status: "ready", category: "motion-photo" });
          if (next.where === "server") {
            this.set(r.id, { category: "motion-photo", where: "server", status: "queued", stage: "waiting to upload" });
            this.uploads.push(r.id);
            void this.pumpUploads();
          } else {
            this.set(r.id, { status: "skipped", category: "motion-photo", where: "none", reason: next.why ?? r.reason });
          }
          break;
        }
        this.set(r.id, { status: r.status, reason: r.reason, ms: r.ms });
        break;
      }
    }
  }

  private async pumpUploads(): Promise<void> {
    if (this.uploading >= MAX_UPLOADS) return;
    const id = this.uploads.shift();
    if (id === undefined) return;
    const it = this.get(id);
    if (!it || it.status !== "queued") return this.pumpUploads();
    const epoch = this.epoch;
    const signal = this.abort.signal;
    this.uploading++;
    void this.pumpUploads(); // and another alongside
    try {
      let shown = 0;
      const progress = (base: number) => (sent: number) => {
        const p = (base + sent) / it.size;
        if (epoch === this.epoch && (p - shown >= 0.01 || p >= 1)) {
          shown = p;
          this.set(id, { progress: p });
        }
      };
      this.set(id, { status: "uploading", progress: 0, stage: undefined });
      const main = await upload(it.file, baseName(it.path), progress(0), signal);
      const video = it.companion
        ? await upload(it.companion.file, baseName(it.companion.path), progress(it.file.size), signal)
        : undefined;
      const view = await createJob({ upload_id: main, ...(video ? { video_upload_id: video } : {}) }, it.settings ?? this.settings);
      if (epoch !== this.epoch) {
        void deleteJob(view.id);
        return;
      }
      this.set(id, { ...fromView(view), progress: undefined });
      if (!isEnded(this.get(id)?.status ?? "done")) {
        this.toWatch.push(id);
        this.pumpWatch();
      }
    } catch (e) {
      if (epoch === this.epoch) this.set(id, { status: "failed", reason: `the upload failed: ${message(e)}`, progress: undefined });
    } finally {
      if (epoch === this.epoch) {
        this.uploading--;
        void this.pumpUploads();
      }
    }
  }

  private pumpWatch() {
    while (this.watching.size < MAX_WATCH && this.toWatch.length > 0) {
      const id = this.toWatch.shift()!;
      const it = this.get(id);
      if (!it?.jobId || isEnded(it.status)) continue;
      const stop = watch(
        it.jobId,
        (v) => {
          if (!this.get(id)) return;
          const p = fromView(v);
          this.set(id, p);
          if (p.status && isEnded(p.status)) this.unwatch(id);
        },
        () => {
          this.set(id, { status: "failed", reason: "lost contact with the server; the job may still finish there" });
          this.unwatch(id);
        },
      );
      this.watching.set(id, stop);
    }
  }

  private unwatch(id: number) {
    this.watching.get(id)?.();
    if (this.watching.delete(id)) this.pumpWatch();
  }

  /** Stop what hasn't finished. Finished results stay. */
  stop() {
    const queued = new Set(this.pool?.cancelQueued((id) => this.get(id)?.status === "queued") ?? []);
    this.epoch++;
    this.abort.abort();
    this.abort = new AbortController();
    this.uploading = 0;
    for (const id of [...queued, ...this.uploads, ...this.toWatch]) this.set(id, { status: "cancelled", progress: undefined });
    this.uploads = [];
    this.toWatch = [];
    for (const it of this.list) {
      if (it.status === "uploading") this.set(it.id, { status: "cancelled", progress: undefined });
      if (it.where === "server" && it.jobId && isRunning(it.status)) {
        const { id, jobId } = it;
        void deleteJob(jobId).then(() => {
          if (isRunning(this.get(id)?.status ?? "done")) this.set(id, { status: "cancelled", progress: undefined, stage: undefined });
          this.unwatch(id);
        });
      }
    }
  }

  /** Forget everything, and delete this batch's files from the server. */
  clear() {
    this.epoch++;
    this.gen++;
    this.pool?.dispose();
    this.pool = null;
    this.abort.abort();
    this.abort = new AbortController();
    this.uploading = 0;
    this.uploads = [];
    for (const stop of this.watching.values()) stop();
    this.watching.clear();
    this.photos.clear();
    this.toWatch = [];
    for (const it of this.list) if (it.jobId) void deleteJob(it.jobId);
    for (const p of this.previews.values()) p.reject(new Error("cleared"));
    this.previews.clear();
    this.list = [];
    this.videos.clear();
    this.taken.clear();
    this.detecting = 0;
    this.codecView = { state: "idle" };
    this.changed();
  }

  // ---- results

  /** Decode a JPEG XL made here, for the comparison view. */
  decode(blob: Blob): Promise<Decoded> {
    return new Promise((resolve, reject) => {
      const id = this.nextPreview--;
      this.previews.set(id, { resolve, reject });
      this.getPool().add({ id, file: blob, memory: 0, make: (bytes) => ({ task: "preview", id, bytes }) }, true);
    });
  }

  download(it: Item, n: number) {
    const o = it.outputs?.[n];
    if (o?.blob) {
      save(o.blob, o.name);
      this.set(it.id, { saved: true });
    }
    else if (o?.href) downloadResult(o.href);
  }

  /** Results made here, as one ZIP. Resolves false if the save was cancelled. */
  async zipDevice(): Promise<boolean> {
    const made = this.list.filter((it) => it.status === "done" && it.outputs?.some((o) => o.blob));
    const files = made.flatMap((it) =>
      (it.outputs ?? []).flatMap((o) => (o.blob && o.crc !== undefined ? [{ name: o.name, blob: o.blob, crc: o.crc }] : [])),
    );
    const both = this.list.some((it) => it.status === "done" && it.where === "server");
    const saved = await saveZip(files, zipName(this.kind === "restore" ? "jpegs" : both ? "photos" : undefined));
    if (saved) for (const it of made) this.set(it.id, { saved: true });
    return saved;
  }

  /** Server results, as one ZIP the server streams. */
  zipServer() {
    downloadZip(this.list.flatMap((it) => (it.status === "done" && it.where === "server" && it.jobId ? [it.jobId] : [])));
  }
}

const batches = new Map<Kind, Batch>();

export function getBatch(kind: Kind): Batch {
  let b = batches.get(kind);
  if (!b) {
    b = new Batch(kind);
    batches.set(kind, b);
  }
  return b;
}

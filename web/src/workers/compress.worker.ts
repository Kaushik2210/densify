/// <reference lib="webworker" />
// Runs densify's Rust core (compiled to wasm) off the main thread: compressing
// photos, estimating sizes for the analyze step, and decoding JPEG XL for the
// comparison slider. One task at a time; the pool runs several workers.
import init, { classify, compress, decodePreview, estimate, isWorthKeeping, reserve, restoreJpeg } from "../wasm/densify_wasm.js";
import { crc32 } from "../lib/crc";
import type { Basis, JobResult, Task, Verification, WorkerInit, WorkerMessage, WorkerTask } from "../lib/protocol";

const scope = self as unknown as DedicatedWorkerGlobalScope;
const post = (m: WorkerMessage, transfer: Transferable[] = []) => scope.postMessage(m, transfer);

/** Past this much wasm memory the worker is replaced, which frees it. */
const SPENT = 256 * 2 ** 20;

let memory: WebAssembly.Memory | undefined;

/** Whether a crash is down to memory: wasm can address 4 GB, and got most of the way. */
const outOfMemory = () => (memory?.buffer.byteLength ?? 0) > 2.5 * 2 ** 30;

/** Start the codec the page compiled, so each worker doesn't load its own. */
const start = (module: WebAssembly.Module) =>
  init({ module_or_path: module }).then(
    (wasm) => {
      memory = wasm.memory;
      post({ type: "ready" });
    },
    (e: unknown) => post({ type: "init-failed", reason: String(e) }),
  );

// Phone media goes to the densify server or CLI. HEIC is decoded there
// because its HEVC images need a decoder that browsers don't expose to pages
// (and libheif's wasm build adds megabytes); Motion Photos and Live Photos
// carry video, which is encoded with ffmpeg.
const SKIP: Record<string, string> = {
  heic: "HEIC photos are converted by the densify server or CLI, which decode HEVC",
  video: "Videos are compressed by the densify server or CLI",
  "dolby-vision": "Dolby Vision video is handled by the densify server or CLI (left as it is unless you opt in)",
  "live-photo": "Live Photos are processed by the densify server or CLI, both halves together",
  "motion-photo":
    "Motion Photo: compressing it here would drop the video inside; the densify server or CLI keeps it whole",
  unsupported: "Not an image format densify understands",
};

/** Estimates use at most this effort: a little pessimistic, much quicker. */
const ESTIMATE_EFFORT = 5;

function compressOrRestore(task: Extract<Task, { task: "compress" }>, ms: () => number): JobResult {
  const input = new Uint8Array(task.bytes);
  // The whole file: a Motion Photo starts like any JPEG.
  const category = classify(input);

  if (category === "jxl") {
    try {
      const restored = restoreJpeg(input);
      const bytes = restored.takeBytes();
      const hashVerified = restored.hashVerified;
      restored.free();
      return {
        id: task.id,
        status: "done",
        data: bytes.buffer as ArrayBuffer,
        crc: crc32(bytes),
        ext: "jpg",
        method: "restore",
        verification: "restored",
        hashVerified,
        ms: ms(),
      };
    } catch (e) {
      const reason = String(e instanceof Error ? e.message : e);
      const notJpeg = /not made from a JPEG/i.test(reason);
      return { id: task.id, status: notJpeg ? "skipped" : "failed", reason, ms: ms() };
    }
  }
  if (category !== "photo") {
    return { id: task.id, status: "skipped", reason: SKIP[category] ?? SKIP.unsupported, category, ms: ms() };
  }

  const { mode, distance, effort, minGain, stripGps } = task.settings;
  const out = compress(input, mode === "exact", distance, effort, stripGps);
  if (out.status !== "done") {
    const result = { id: task.id, status: out.status as "skipped" | "failed", reason: out.reason, ms: ms() };
    out.free();
    return result;
  }
  const data = out.takeData();
  const result: JobResult = isWorthKeeping(input.length, data.length, minGain)
    ? {
        id: task.id,
        status: "done",
        data: data.buffer as ArrayBuffer,
        crc: crc32(data),
        ext: "jxl",
        method: out.method,
        verification: out.verification as Verification,
        score: out.score ?? undefined,
        ms: ms(),
      }
    : { id: task.id, status: "nogain", outputSize: data.length, ms: ms() };
  out.free();
  return result;
}

function run(task: Task, start: number): JobResult {
  const ms = () => performance.now() - start;
  switch (task.task) {
    case "compress":
      return compressOrRestore(task, ms);
    case "estimate": {
      const s = task.settings;
      const e = estimate(
        new Uint8Array(task.bytes),
        s.mode === "exact",
        s.distance,
        Math.min(s.effort, ESTIMATE_EFFORT),
        s.motionPhoto === "split",
        s.dolbyVision === "base-layer",
      );
      const result: JobResult = {
        id: task.id,
        status: "estimate",
        gen: task.gen,
        category: e.category,
        low: e.low,
        high: e.high,
        basis: e.basis as Basis,
        note: e.note,
        ms: ms(),
      };
      e.free();
      return result;
    }
    case "preview": {
      const p = decodePreview(new Uint8Array(task.bytes));
      const rgba = p.takeRgba();
      const result: JobResult = {
        id: task.id,
        status: "preview",
        width: p.width,
        height: p.height,
        rgba: rgba.buffer as ArrayBuffer,
        ms: ms(),
      };
      p.free();
      return result;
    }
  }
}

function transferables(r: JobResult): Transferable[] {
  if (r.status === "done") return [r.data];
  if (r.status === "preview") return [r.rgba];
  return [];
}

scope.onmessage = (event: MessageEvent<WorkerInit | WorkerTask>) => {
  if ("module" in event.data) return void start(event.data.module);
  const task = event.data;
  const began = performance.now();
  let result: JobResult;
  try {
    if (task.task === "compress") reserve(task.memory);
    result = run(task, began);
  } catch (e) {
    // A Rust panic aborts the wasm instance; the pool replaces this worker.
    result = {
      id: task.id,
      status: "failed",
      reason: outOfMemory()
        ? "This photo needs more memory than a browser page can use. Exact mode needs less, and the densify command-line tool has no such limit. The original is untouched."
        : `The codec stopped on this file (${String(e instanceof Error ? e.message : e)}). The original is untouched.`,
      ms: performance.now() - began,
      crashed: true,
    };
  }
  const spent = (memory?.buffer.byteLength ?? 0) > SPENT;
  post({ type: "result", result, spent }, transferables(result));
};

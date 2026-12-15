/// <reference lib="webworker" />
// Runs densify's Rust core (compiled to wasm) off the main thread. One job at a
// time; the pool runs several workers for parallelism.
import init, { classify, compress, isWorthKeeping, restoreJpeg } from "../wasm/densify_wasm.js";
import type { Job, JobResult, Verification, WorkerMessage } from "../lib/protocol";

const scope = self as unknown as DedicatedWorkerGlobalScope;
const post = (m: WorkerMessage, transfer: Transferable[] = []) => scope.postMessage(m, transfer);

const ready = init({ module_or_path: new URL("../wasm/densify_wasm_bg.wasm", import.meta.url) }).then(
  () => post({ type: "ready" }),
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

function run(job: Job, start: number): JobResult {
  const input = new Uint8Array(job.bytes);
  const ms = () => performance.now() - start;
  // The whole file: a Motion Photo starts like any JPEG.
  const category = classify(input);

  if (category === "jxl") {
    try {
      const restored = restoreJpeg(input);
      const bytes = restored.takeBytes();
      return {
        id: job.id,
        status: "done",
        data: bytes.buffer as ArrayBuffer,
        ext: "jpg",
        method: "restore",
        verification: "restored",
        hashVerified: restored.hashVerified,
        ms: ms(),
      };
    } catch (e) {
      const reason = String(e instanceof Error ? e.message : e);
      const notJpeg = /not made from a JPEG/i.test(reason);
      return { id: job.id, status: notJpeg ? "skipped" : "failed", reason, ms: ms() };
    }
  }
  if (category !== "photo") {
    return { id: job.id, status: "skipped", reason: SKIP[category] ?? SKIP.unsupported, ms: ms() };
  }

  const { mode, distance, effort, minGain, stripGps } = job.settings;
  const out = compress(input, mode === "exact", distance, effort, stripGps);
  if (out.status !== "done") {
    return { id: job.id, status: out.status as "skipped" | "failed", reason: out.reason, ms: ms() };
  }
  const data = out.takeData();
  if (!isWorthKeeping(input.length, data.length, minGain)) {
    return { id: job.id, status: "nogain", outputSize: data.length, ms: ms() };
  }
  return {
    id: job.id,
    status: "done",
    data: data.buffer as ArrayBuffer,
    ext: "jxl",
    method: out.method,
    verification: out.verification as Verification,
    score: out.score ?? undefined,
    ms: ms(),
  };
}

scope.onmessage = async (event: MessageEvent<Job>) => {
  await ready;
  const job = event.data;
  const start = performance.now();
  let result: JobResult;
  try {
    result = run(job, start);
  } catch (e) {
    // A Rust panic aborts the wasm instance; the pool replaces this worker.
    result = {
      id: job.id,
      status: "failed",
      reason: `The codec stopped on this file (${String(e instanceof Error ? e.message : e)}). The original is untouched.`,
      ms: performance.now() - start,
      crashed: true,
    };
  }
  post({ type: "result", result }, result.status === "done" ? [result.data] : []);
};

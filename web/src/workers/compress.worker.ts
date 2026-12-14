/// <reference lib="webworker" />
// Runs densify's Rust core (compiled to wasm) off the main thread. One job at a
// time; the pool runs several workers for parallelism.
import init, { compress, detectCategory, isWorthKeeping, restoreJpeg } from "../wasm/densify_wasm.js";
import type { Job, JobResult, Verification, WorkerMessage } from "../lib/protocol";

const scope = self as unknown as DedicatedWorkerGlobalScope;
const post = (m: WorkerMessage, transfer: Transferable[] = []) => scope.postMessage(m, transfer);

const ready = init({ module_or_path: new URL("../wasm/densify_wasm_bg.wasm", import.meta.url) }).then(
  () => post({ type: "ready" }),
  (e: unknown) => post({ type: "init-failed", reason: String(e) }),
);

const SKIP: Record<string, string> = {
  heic: "HEIC photos need the CLI or self-hosted server (coming with phone-media support)",
  video: "Videos are compressed by the CLI or self-hosted server",
  "live-photo": "Live Photos need the CLI or self-hosted server",
  "motion-photo": "Motion Photos need the CLI or self-hosted server",
  unsupported: "Not an image format densify understands",
};

function run(job: Job, start: number): JobResult {
  const input = new Uint8Array(job.bytes);
  const ms = () => performance.now() - start;
  const category = detectCategory(input.subarray(0, 256));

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

  const { mode, distance, effort, minGain } = job.settings;
  const out = compress(input, mode === "exact", distance, effort);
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

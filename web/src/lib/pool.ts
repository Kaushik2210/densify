// A small pool of codec workers. Files are read only when a worker is free,
// so dropping thousands of photos doesn't load them all into memory. Big photos
// need gigabytes while they're encoded, so fewer of them run at once: past the
// memory a computer has free, it swaps to disk and everything crawls.
import { loadModule } from "./codec";
import type { JobResult, Mode, Task, WorkerInit, WorkerMessage, WorkerTask } from "./protocol";

export type CodecState = "idle" | "loading" | "ready" | "failed";

/** Work for a worker: a file, and how to turn its bytes into a task. */
export interface Pending {
  id: number;
  file: Blob;
  /** Bytes of memory it may need; see `memoryNeeded`. */
  memory: number;
  make: (bytes: ArrayBuffer) => Task;
}

/** Peak codec memory per pixel, measured on 24-megapixel photos and rounded up. */
const BYTES_PER_PIXEL = { visual: 124, exact: 78 };

/** An estimate rarely needs a tenth of it, but may have to try exact mode. */
export function memoryNeeded(task: "compress" | "estimate", mode: Mode, pixels: number): number {
  return pixels * (task === "compress" ? BYTES_PER_PIXEL[mode] : 60);
}

/** Memory the pool may plan to use, in bytes. */
function memoryBudget(): number {
  // Chromium says roughly how much RAM there is; elsewhere, assume 8 GB.
  const gb = typeof navigator !== "undefined" ? ((navigator as { deviceMemory?: number }).deviceMemory ?? 8) : 8;
  return Math.min(gb, 16) * 0.3 * 2 ** 30;
}

interface Slot {
  worker: Worker;
  busy: number | null;
  /** Bytes set aside for the work it's doing. */
  memory: number;
  ready: boolean;
}

export class Pool {
  private slots: Slot[] = [];
  private queue: Pending[] = [];
  private readonly budget = memoryBudget();

  constructor(
    private readonly size: number,
    private readonly onResult: (r: JobResult) => void,
    private readonly onStart: (id: number) => void,
    private readonly onState: (s: CodecState, reason?: string) => void,
  ) {}

  static defaultSize(): number {
    const cores = typeof navigator !== "undefined" ? navigator.hardwareConcurrency || 2 : 2;
    return Math.max(1, Math.min(4, cores - 1));
  }

  /** Queue work; `first` puts it ahead of everything waiting (previews). */
  add(p: Pending, first = false) {
    if (first) this.queue.unshift(p);
    else this.queue.push(p);
    if (this.slots.length === 0) {
      this.onState("loading");
      for (let i = 0; i < this.size; i++) this.slots.push(this.spawn());
    }
    this.pump();
  }

  /** Drops queued work (running work finishes) that `which` picks, or all of it. Returns the ids dropped. */
  cancelQueued(which: (id: number) => boolean = () => true): number[] {
    const dropped = this.queue.filter((p) => which(p.id)).map((p) => p.id);
    this.queue = this.queue.filter((p) => !which(p.id));
    return dropped;
  }

  /** Stop work already running that `which` picks. Its result never arrives. */
  abandon(which: (id: number) => boolean) {
    for (const s of [...this.slots]) if (s.busy !== null && which(s.busy)) this.replace(s);
  }

  dispose() {
    this.queue = [];
    for (const s of this.slots) s.worker.terminate();
    this.slots = [];
  }

  private spawn(): Slot {
    const worker = new Worker(new URL("../workers/compress.worker.ts", import.meta.url), { type: "module" });
    const slot: Slot = { worker, busy: null, memory: 0, ready: false };
    worker.onmessage = (e: MessageEvent<WorkerMessage>) => this.message(slot, e.data);
    worker.onerror = (e) => {
      e.preventDefault();
      if (this.slots.includes(slot)) this.crash(slot, `The codec worker stopped: ${e.message || "unknown error"}`);
    };
    loadModule().then(
      (module) => worker.postMessage({ module } satisfies WorkerInit),
      (e: unknown) => this.message(slot, { type: "init-failed", reason: String(e instanceof Error ? e.message : e) }),
    );
    return slot;
  }

  private message(slot: Slot, m: WorkerMessage) {
    if (!this.slots.includes(slot)) return; // replaced since
    if (m.type === "ready") {
      slot.ready = true;
      this.onState("ready");
      this.pump();
    } else if (m.type === "init-failed") {
      this.onState("failed", m.reason);
      this.crash(slot, `The codec could not start: ${m.reason}`, false);
    } else {
      slot.busy = null;
      this.onResult(m.result);
      // Wasm memory never shrinks, so a worker that needed a lot of it goes.
      if (m.spent || (m.result.status === "failed" && m.result.crashed)) this.replace(slot);
      this.pump();
    }
  }

  private crash(slot: Slot, reason: string, respawn = true) {
    if (slot.busy !== null) {
      this.onResult({ id: slot.busy, status: "failed", reason, ms: 0, crashed: true });
      slot.busy = null;
    }
    if (respawn) this.replace(slot);
    else this.fail(reason);
  }

  private fail(reason: string) {
    for (const p of this.cancelQueued()) this.onResult({ id: p, status: "failed", reason, ms: 0 });
    this.dispose();
  }

  private replace(slot: Slot) {
    slot.worker.terminate();
    const i = this.slots.indexOf(slot);
    if (i >= 0) this.slots[i] = this.spawn();
  }

  private pump() {
    for (const slot of this.slots) {
      if (!slot.ready || slot.busy !== null) continue;
      const next = this.queue[0];
      if (!next) return;
      const used = this.slots.reduce((sum, s) => sum + (s.busy === null ? 0 : s.memory), 0);
      // One always runs, however big. The rest wait for room, in order.
      if (used > 0 && used + next.memory > this.budget) return;
      this.queue.shift();
      slot.busy = next.id;
      slot.memory = next.memory;
      this.onStart(next.id);
      next.file.arrayBuffer().then(
        (bytes) => {
          const task: WorkerTask = { ...next.make(bytes), memory: next.memory };
          slot.worker.postMessage(task, [bytes]);
        },
        (e: unknown) => {
          if (!this.slots.includes(slot)) return;
          slot.busy = null;
          this.onResult({ id: next.id, status: "failed", reason: `Could not read the file: ${String(e)}`, ms: 0 });
          this.pump();
        },
      );
    }
  }
}

// A small pool of codec workers. Files are read only when a worker is free,
// so dropping thousands of photos doesn't load them all into memory.
import type { JobResult, Task, WorkerMessage } from "./protocol";

export type CodecState = "idle" | "loading" | "ready" | "failed";

/** Work for a worker: a file, and how to turn its bytes into a task. */
export interface Pending {
  id: number;
  file: Blob;
  make: (bytes: ArrayBuffer) => Task;
}

interface Slot {
  worker: Worker;
  busy: number | null;
  ready: boolean;
}

export class Pool {
  private slots: Slot[] = [];
  private queue: Pending[] = [];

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

  dispose() {
    this.queue = [];
    for (const s of this.slots) s.worker.terminate();
    this.slots = [];
  }

  private spawn(): Slot {
    const worker = new Worker(new URL("../workers/compress.worker.ts", import.meta.url), { type: "module" });
    const slot: Slot = { worker, busy: null, ready: false };
    worker.onmessage = (e: MessageEvent<WorkerMessage>) => this.message(slot, e.data);
    worker.onerror = (e) => {
      e.preventDefault();
      this.crash(slot, `The codec worker stopped: ${e.message || "unknown error"}`);
    };
    return slot;
  }

  private message(slot: Slot, m: WorkerMessage) {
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
      if (m.result.status === "failed" && m.result.crashed) this.replace(slot);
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
      const next = this.queue.shift();
      if (!next) return;
      slot.busy = next.id;
      this.onStart(next.id);
      next.file.arrayBuffer().then(
        (bytes) => slot.worker.postMessage(next.make(bytes), [bytes]),
        (e: unknown) => {
          slot.busy = null;
          this.onResult({ id: next.id, status: "failed", reason: `Could not read the file: ${String(e)}`, ms: 0 });
          this.pump();
        },
      );
    }
  }
}

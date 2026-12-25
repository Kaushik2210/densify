// Messages between the page and the compression workers.

export type Mode = "visual" | "exact";
export type LivePhotoPolicy = "compress" | "still-only" | "keep";
export type MotionPhotoPolicy = "rebuild" | "split" | "keep";
export type DolbyVisionPolicy = "skip" | "base-layer";

export interface Settings {
  mode: Mode;
  /** Butteraugli distance for visual mode, 0.5–3.0. */
  distance: number;
  /** Encoder effort 1–9. */
  effort: number;
  /** Minimum fraction saved for an output to be kept, 0–0.99. */
  minGain: number;
  /** Remove GPS locations from outputs. */
  stripGps: boolean;
  /** VMAF target for video in visual mode, 90–98 (server). */
  vmaf: number;
  livePhoto: LivePhotoPolicy;
  motionPhoto: MotionPhotoPolicy;
  dolbyVision: DolbyVisionPolicy;
}

export const DEFAULT_SETTINGS: Settings = {
  mode: "visual",
  distance: 1.0,
  effort: 5,
  minGain: 0,
  stripGps: false,
  vmaf: 95,
  livePhoto: "compress",
  motionPhoto: "rebuild",
  dolbyVision: "skip",
};

/** What a worker is asked to do with a file's bytes. */
export type Task =
  | { task: "compress"; id: number; bytes: ArrayBuffer; settings: Settings }
  | { task: "estimate"; id: number; gen: number; bytes: ArrayBuffer; settings: Settings }
  | { task: "preview"; id: number; bytes: ArrayBuffer };

/** The first message a worker gets. */
export type WorkerInit = { module: WebAssembly.Module };

/** A task as the worker gets it, with the memory it may need in bytes. */
export type WorkerTask = Task & { memory: number };

export type Verification = "bit-exact" | "pixel-exact" | "ssimulacra2" | "restored" | "other";

export type Basis = "measured" | "sampled" | "typical" | "kept";

export interface EstimateResult {
  id: number;
  status: "estimate";
  /** Echoed from the task, so answers for old settings can be ignored. */
  gen: number;
  category: string;
  low: number;
  high: number;
  basis: Basis;
  note: string;
  ms: number;
}

export interface PreviewResult {
  id: number;
  status: "preview";
  width: number;
  height: number;
  rgba: ArrayBuffer;
  ms: number;
}

export type JobResult =
  | {
      id: number;
      status: "done";
      data: ArrayBuffer;
      /** CRC-32 of `data`, for ZIPs. */
      crc: number;
      /** Extension of the output file. */
      ext: "jxl" | "jpg";
      method: string;
      verification: Verification;
      score?: number;
      hashVerified?: boolean;
      ms: number;
    }
  | { id: number; status: "nogain"; outputSize: number; ms: number }
  | {
      id: number;
      status: "skipped" | "failed";
      reason: string;
      ms: number;
      crashed?: boolean;
      /** What the file turned out to be, when that's why it was skipped. */
      category?: string;
    }
  | EstimateResult
  | PreviewResult;

export type WorkerMessage = { type: "ready" } | { type: "init-failed"; reason: string } | { type: "result"; result: JobResult; /** It holds too much memory to keep. */ spent: boolean };

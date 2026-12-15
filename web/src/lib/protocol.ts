// Messages between the page and the compression workers.

export type Mode = "visual" | "exact";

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
}

export interface Job {
  id: number;
  bytes: ArrayBuffer;
  settings: Settings;
}

export type Verification = "bit-exact" | "pixel-exact" | "ssimulacra2" | "restored" | "other";

export type JobResult =
  | {
      id: number;
      status: "done";
      data: ArrayBuffer;
      /** Extension of the output file. */
      ext: "jxl" | "jpg";
      method: string;
      verification: Verification;
      score?: number;
      hashVerified?: boolean;
      ms: number;
    }
  | { id: number; status: "nogain"; outputSize: number; ms: number }
  | { id: number; status: "skipped" | "failed"; reason: string; ms: number; crashed?: boolean };

export type WorkerMessage = { type: "ready" } | { type: "init-failed"; reason: string } | { type: "result"; result: JobResult };

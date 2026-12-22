// The densify server, for what a browser can't do: video, HEIC, Live Photos
// and Motion Photos. Files go up with tus (resumable), a job is created for
// each, and its progress arrives as server-sent events. Nothing is uploaded
// until the user presses Start.
import { Upload } from "tus-js-client";
import type { Settings } from "./protocol";
import { PHOTOS_ONLY } from "./site";

/**
 * Where the server is: `NEXT_PUBLIC_DENSIFY_SERVER` at build time, or the
 * page's own origin in production (behind one reverse proxy), or the
 * server's default port while developing.
 */
export const SERVER: string = (
  process.env.NEXT_PUBLIC_DENSIFY_SERVER ?? (process.env.NODE_ENV === "production" ? "" : "http://localhost:8080")
).replace(/\/$/, "");

export const url = (path: string) => `${SERVER}${path}`;

export interface ServerInfo {
  version: string;
  self_hosted: boolean;
  /** Modes its tools support: "exact" and/or "visual". */
  modes: string[];
  max_upload_bytes: number | null;
  max_video_minutes: number | null;
  retention_hours: number;
}

export type JobStatus = "queued" | "running" | "done" | "no_gain" | "skipped" | "failed" | "cancelled";
export const FINISHED = new Set<JobStatus>(["done", "no_gain", "skipped", "failed", "cancelled"]);

export type ServerVerification =
  | { kind: "bit_exact"; blake3: string }
  | { kind: "pixel_exact" }
  | { kind: "ssimulacra2"; score: number }
  | { kind: "vmaf"; score: number; target: number }
  | { kind: "remux" }
  | { kind: "link_verified"; content_id: string };

export interface JobView {
  id: string;
  status: JobStatus;
  kind: "video" | "heic" | "motion_photo" | "live_photo";
  mode: "visual" | "exact";
  stage?: string;
  fraction?: number;
  queue_position?: number;
  input_size: number;
  output_size?: number;
  verification?: ServerVerification;
  notes: string[];
  message?: string;
  outputs?: { download: string; file_name: string; size: number }[];
  frames?: { at?: number; before: string; after: string }[];
  finished_at?: number;
  expires_at?: number;
}

/** The server's capabilities, or null when there's no server to talk to. */
export async function serverInfo(): Promise<ServerInfo | null> {
  if (PHOTOS_ONLY) return null;
  try {
    const r = await fetch(url("/api/info"), { signal: AbortSignal.timeout(4000), cache: "no-store" });
    if (!r.ok) return null;
    const info = (await r.json()) as ServerInfo;
    return Array.isArray(info.modes) ? info : null;
  } catch {
    return null;
  }
}

async function errorText(r: Response): Promise<string> {
  try {
    const body = (await r.json()) as { error?: string };
    if (body.error) return body.error;
  } catch {
    // not JSON
  }
  return `the server answered ${r.status}`;
}

/** Upload a file with tus; resolves to its upload id. */
export function upload(
  file: File,
  name: string,
  onProgress: (sent: number, total: number) => void,
  signal: AbortSignal,
): Promise<string> {
  return new Promise((resolve, reject) => {
    const up = new Upload(file, {
      endpoint: url("/api/uploads"),
      metadata: { filename: name, filetype: file.type },
      chunkSize: 64 * 1024 * 1024,
      retryDelays: [0, 2000, 5000, 10_000, 30_000],
      removeFingerprintOnSuccess: true,
      onProgress,
      onSuccess: () => {
        const id = up.url?.split("/").pop();
        if (id) resolve(id);
        else reject(new Error("the server didn't say where the upload went"));
      },
      onError: (e) => {
        const detail = (e as { originalResponse?: { getBody(): string } }).originalResponse?.getBody();
        let message = e.message;
        try {
          message = (JSON.parse(detail ?? "") as { error?: string }).error ?? message;
        } catch {
          // keep tus's message
        }
        reject(new Error(message));
      },
    });
    signal.addEventListener("abort", () => {
      up.abort(true).catch(() => undefined);
      reject(new DOMException("stopped", "AbortError"));
    });
    // Carry on where an interrupted upload of the same file left off.
    up.findPreviousUploads().then(
      (previous) => {
        if (previous.length > 0) up.resumeFromPreviousUpload(previous[0]);
        if (!signal.aborted) up.start();
      },
      () => signal.aborted || up.start(),
    );
  });
}

export interface NewJob {
  upload_id: string;
  video_upload_id?: string;
}

/** Create a job for uploaded files, with the page's settings. */
export async function createJob(job: NewJob, s: Settings): Promise<JobView> {
  const body = {
    ...job,
    mode: s.mode,
    vmaf: s.vmaf,
    distance: s.distance,
    strip_gps: s.stripGps,
    live_photo: s.livePhoto,
    motion_photo: s.motionPhoto,
    dolby_vision: s.dolbyVision,
    // Unset, each part gets the server's default (10% for HEIC).
    ...(s.minGain > 0 ? { min_gain: s.minGain } : {}),
  };
  const r = await fetch(url("/api/jobs"), {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });
  if (!r.ok) throw new Error(await errorText(r));
  return (await r.json()) as JobView;
}

/** Follow a job's status until it finishes. Returns a function that stops following. */
export function watch(id: string, onView: (v: JobView) => void, onLost: () => void): () => void {
  const events = new EventSource(url(`/api/jobs/${id}/events`));
  let misses = 0;
  events.addEventListener("status", (e) => {
    misses = 0;
    const view = JSON.parse((e as MessageEvent<string>).data) as JobView;
    onView(view);
    if (FINISHED.has(view.status)) events.close();
  });
  // EventSource reconnects by itself; give up only if it keeps failing.
  events.onerror = () => {
    if (events.readyState === EventSource.CLOSED || ++misses > 10) {
      events.close();
      onLost();
    }
  };
  return () => events.close();
}

export async function deleteJob(id: string): Promise<void> {
  await fetch(url(`/api/jobs/${id}`), { method: "DELETE" }).catch(() => undefined);
}

/**
 * A hidden frame that downloads land in: a navigation the browser saves to
 * disk as it arrives (no copy in memory, however large), and an error page,
 * if any, never replaces this one.
 */
function downloadFrame(): string {
  const name = "densify-download";
  if (!document.querySelector(`iframe[name="${name}"]`)) {
    const frame = document.createElement("iframe");
    frame.name = name;
    frame.hidden = true;
    frame.title = "Downloads";
    document.body.append(frame);
  }
  return name;
}

/** Save one server result. */
export function downloadResult(path: string) {
  const a = document.createElement("a");
  a.href = url(path);
  a.target = downloadFrame();
  a.rel = "noopener";
  document.body.append(a);
  a.click();
  a.remove();
}

/** Save every result of these jobs as one ZIP, streamed by the server. */
export function downloadZip(jobIds: string[]) {
  const form = document.createElement("form");
  form.method = "POST";
  form.action = url("/api/zip");
  form.target = downloadFrame();
  form.hidden = true;
  const input = document.createElement("input");
  input.type = "hidden";
  input.name = "jobs";
  input.value = jobIds.join(",");
  form.append(input);
  document.body.append(form);
  form.submit();
  form.remove();
}

"use client";
import { formatBytes, formatSaved, formatSeconds } from "@/lib/format";
import type { Verification } from "@/lib/protocol";
import { AlertIcon, CheckIcon, ClockIcon, DownloadIcon, MinusIcon, Spinner, XIcon } from "./Icons";

export type ItemStatus = "queued" | "working" | "done" | "nogain" | "skipped" | "failed" | "cancelled";

export interface Item {
  id: number;
  path: string;
  file: File;
  size: number;
  status: ItemStatus;
  modeLabel: string;
  output?: Blob;
  outName?: string;
  outputSize?: number;
  method?: string;
  verification?: Verification;
  score?: number;
  hashVerified?: boolean;
  reason?: string;
  ms?: number;
}

const METHOD: Record<string, string> = {
  "jpeg-recompress": "JPEG → JXL, lossless",
  lossless: "Lossless JXL",
  lossy: "Lossy JXL",
  restore: "Restored JPEG",
};

function Stamp({ item }: { item: Item }) {
  const v = item.verification;
  let text = "";
  let title = "";
  if (v === "bit-exact") {
    text = "Restorable";
    title = "Rebuilding the JPEG from this file gives back the original bytes (BLAKE3 checked).";
  } else if (v === "pixel-exact") {
    text = "Pixel-identical";
    title = "Decoded pixels were compared with the original: every value matches.";
  } else if (v === "ssimulacra2") {
    text = `SSIMULACRA2 ${item.score?.toFixed(1) ?? "–"}`;
    title = "Perceptual similarity to the original: 90+ is hard to tell apart, 70+ is high quality.";
  } else if (v === "restored") {
    text = item.hashVerified ? "Original bytes" : "Decoders agree";
    title = item.hashVerified
      ? "Matches the BLAKE3 recorded when the file was compressed."
      : "No hash recorded; two independent decoders produced the same JPEG.";
  }
  if (!text) return null;
  return (
    <span
      title={title}
      className="inline-flex items-center gap-1 rounded border border-accent/40 bg-accent-soft px-2 py-0.5 font-mono text-xs whitespace-nowrap text-accent"
    >
      <CheckIcon className="size-3.5" />
      {text}
    </span>
  );
}

function StatusIcon({ status }: { status: ItemStatus }) {
  const cls = "size-5 shrink-0";
  switch (status) {
    case "working":
      return <Spinner className={`${cls} text-accent`} />;
    case "queued":
      return <ClockIcon className={`${cls} text-muted`} />;
    case "done":
      return <CheckIcon className={`${cls} text-accent`} />;
    case "failed":
      return <AlertIcon className={`${cls} text-danger`} />;
    case "cancelled":
      return <XIcon className={`${cls} text-muted`} />;
    default:
      return <MinusIcon className={`${cls} text-muted`} />;
  }
}

function detail(item: Item): { text: string; tone: "muted" | "warn" | "danger" } {
  switch (item.status) {
    case "queued":
      return { text: `${formatBytes(item.size)} · waiting`, tone: "muted" };
    case "working":
      return { text: `${formatBytes(item.size)} · compressing and verifying…`, tone: "muted" };
    case "cancelled":
      return { text: "Stopped before it started", tone: "muted" };
    case "nogain": {
      const out = item.outputSize ?? 0;
      const text =
        out >= item.size
          ? `Original kept: as JPEG XL it would be ${formatBytes(out)}, ${Math.max(1, Math.round(((out - item.size) / item.size) * 100))}% larger`
          : `Original kept: best result was ${formatBytes(out)}, only ${formatSaved(item.size, out)} smaller`;
      return { text, tone: "muted" };
    }
    case "skipped":
      return { text: `Skipped: ${item.reason}`, tone: "muted" };
    case "failed":
      return { text: `Original kept: ${item.reason}`, tone: "danger" };
    case "done":
      return {
        text: [METHOD[item.method ?? ""] ?? item.method, item.modeLabel, item.ms ? formatSeconds(item.ms) : ""]
          .filter(Boolean)
          .join(" · "),
        tone: "muted",
      };
  }
}

export function ResultList({ items, onDownload }: { items: Item[]; onDownload: (i: Item) => void }) {
  return (
    <ul className="divide-y divide-border overflow-hidden rounded-xl border border-border bg-surface">
      {items.map((item) => {
        const d = detail(item);
        const done = item.status === "done" && item.outputSize !== undefined;
        const ratio = done ? Math.min(1, item.outputSize! / item.size) : 0;
        const grew = done && item.outputSize! > item.size;
        return (
          <li
            key={item.id}
            className="grid grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-x-3 gap-y-2 px-4 py-3 sm:grid-cols-[auto_minmax(0,1fr)_12rem_auto]"
          >
            <StatusIcon status={item.status} />
            <div className="min-w-0">
              <p className="font-medium [overflow-wrap:anywhere]">
                {item.path}
              </p>
              <p
                className={`text-sm break-words ${d.tone === "danger" ? "text-danger" : "text-muted"}`}
              >
                {d.text}
              </p>
            </div>

            <div className="col-span-3 col-start-1 row-start-2 sm:col-span-1 sm:col-start-3 sm:row-start-1">
              {done && (
                <div>
                  <div className="flex items-baseline justify-between gap-2 text-sm">
                    <span className="tabular font-mono text-muted">
                      {formatBytes(item.size)} → <span className="text-text">{formatBytes(item.outputSize!)}</span>
                    </span>
                    {item.verification !== "restored" && (
                      <span className="tabular font-mono font-semibold text-accent">
                        −{formatSaved(item.size, item.outputSize!)}
                      </span>
                    )}
                  </div>
                  {!grew && (
                    <div
                      className="mt-1 h-1.5 overflow-hidden rounded-full bg-bar-in"
                      role="img"
                      aria-label={`Output is ${Math.round(ratio * 100)}% of the original size`}
                    >
                      <div className="h-full rounded-full bg-accent" style={{ width: `${Math.max(1, ratio * 100)}%` }} />
                    </div>
                  )}
                  <div className="mt-1.5">
                    <Stamp item={item} />
                  </div>
                </div>
              )}
            </div>

            <div className="col-start-3 row-start-1 sm:col-start-4">
              {item.status === "done" && (
                <button
                  type="button"
                  onClick={() => onDownload(item)}
                  aria-label={`Download ${item.outName}`}
                  title={`Download ${item.outName}`}
                  className="inline-flex size-11 cursor-pointer items-center justify-center rounded-md border border-border-strong transition-colors hover:bg-surface-2"
                >
                  <DownloadIcon />
                </button>
              )}
            </div>
          </li>
        );
      })}
    </ul>
  );
}

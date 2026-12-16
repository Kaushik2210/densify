"use client";
import { memo } from "react";
import type { Item, Quality } from "@/lib/batch";
import { baseName, formatBytes, formatRange, formatSaved, formatSavedRange, formatSeconds } from "@/lib/format";
import { CATEGORY_LABEL } from "@/lib/media";
import {
  AlertIcon,
  CheckIcon,
  ClockIcon,
  CompareIcon,
  DeviceIcon,
  DownloadIcon,
  MinusIcon,
  ServerIcon,
  Spinner,
  XIcon,
} from "./Icons";

const METHOD: Record<string, string> = {
  "jpeg-recompress": "JPEG → JXL, lossless",
  lossless: "Lossless JXL",
  lossy: "Lossy JXL",
  restore: "Restored JPEG",
};

const BASIS: Record<string, string> = {
  measured: "measured",
  sampled: "from samples",
  typical: "typical range",
};

const sentence = (s: string) => (s ? s[0].toUpperCase() + s.slice(1) : s);

export function qualityText(q: Quality): { text: string; title: string } {
  switch (q.kind) {
    case "bit-exact":
      return { text: "Restorable", title: "Rebuilding the JPEG from this file gives back the original bytes (BLAKE3 checked)." };
    case "pixel-exact":
      return { text: "Pixel-identical", title: "Decoded pixels were compared with the original: every value matches." };
    case "ssimulacra2":
      return {
        text: `SSIMULACRA2 ${q.score.toFixed(1)}`,
        title: "Perceptual similarity to the original: 90+ is hard to tell apart, 70+ is high quality.",
      };
    case "vmaf":
      return {
        text: `VMAF ${q.score.toFixed(1)}`,
        title: `Pooled VMAF against the original, encoded to a target of ${q.target}. 95 is hard to tell apart.`,
      };
    case "remux":
      return { text: "Streams untouched", title: "Exact mode: the video and audio were copied into a new container, not re-encoded." };
    case "linked":
      return {
        text: "Link verified",
        title: "Photo and video were re-read and still carry the same identifier, so Photos keeps them together.",
      };
    case "restored":
      return q.hashVerified
        ? { text: "Original bytes", title: "Matches the BLAKE3 recorded when the file was compressed." }
        : { text: "Decoders agree", title: "No hash recorded; two independent decoders produced the same JPEG." };
  }
}

function Stamp({ q }: { q: Quality }) {
  const { text, title } = qualityText(q);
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

function StatusIcon({ item }: { item: Item }) {
  const cls = "size-5 shrink-0";
  switch (item.status) {
    case "detecting":
    case "estimating":
    case "uploading":
    case "working":
      return <Spinner className={`${cls} text-accent`} />;
    case "ready":
      return item.where === "none" ? <MinusIcon className={`${cls} text-muted`} /> : <ClockIcon className={`${cls} text-muted`} />;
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

function detail(item: Item): { text: string; tone: "muted" | "danger" } {
  const muted = (text: string) => ({ text, tone: "muted" as const });
  const server = item.where === "server";
  switch (item.status) {
    case "detecting":
      return muted("Looking at the file…");
    case "estimating":
      return muted("Estimating…");
    case "ready": {
      if (item.where === "none") return muted(`Won't be processed: ${item.why}`);
      const e = item.estimate;
      const parts = [e && e.basis !== "kept" ? `Estimate ${BASIS[e.basis] ?? e.basis}` : "", sentence(e?.note ?? "")];
      if (server && item.why) parts.push(sentence(item.why));
      return muted(parts.filter(Boolean).join(". "));
    }
    case "queued":
      return muted(server ? sentence(item.stage ?? "Waiting to upload") : "Waiting");
    case "uploading":
      return muted(`Uploading${item.progress != null ? ` ${Math.floor(item.progress * 100)}%` : "…"}`);
    case "working":
      if (!server) return muted("Compressing and verifying…");
      return muted(`${sentence(item.stage ?? "working")}${item.progress != null ? ` · ${Math.floor(item.progress * 100)}%` : ""}`);
    case "cancelled":
      return muted("Stopped. The original is untouched");
    case "nogain": {
      if (server) return muted(`Original kept: ${item.reason}`);
      const out = item.outputSize ?? 0;
      return muted(
        out >= item.size
          ? `Original kept: as JPEG XL it would be ${formatBytes(out)}, ${Math.max(1, Math.round(((out - item.size) / item.size) * 100))}% larger`
          : `Original kept: best result was ${formatBytes(out)}, only ${formatSaved(item.size, out)} smaller`,
      );
    }
    case "skipped":
      return muted(`Original kept: ${item.reason}`);
    case "failed":
      return { text: `Original kept: ${item.reason}`, tone: "danger" };
    case "done": {
      const s = item.settings;
      const still = `visual d${s?.distance.toFixed(1)}`;
      const label = !s
        ? ""
        : s.mode === "exact"
          ? "exact"
          : item.category === "photo" || item.category === "heic"
            ? still
            : item.category === "live-photo"
              ? `${still}, VMAF ${s.vmaf}`
              : `visual, VMAF ${s.vmaf}`;
      return muted(
        [
          item.method ? (METHOD[item.method] ?? item.method) : "",
          item.category === "jxl" ? "" : label,
          item.ms ? formatSeconds(item.ms) : "",
          ...(item.notes ?? []).map(sentence),
        ]
          .filter(Boolean)
          .join(" · "),
      );
    }
  }
}

function WhereBadge({ item }: { item: Item }) {
  if (item.where === "device") {
    return (
      <span title="Processed in this browser. The file never leaves your device." className="inline-flex items-center gap-1">
        <DeviceIcon className="size-3.5" />
        on this device, never uploaded
      </span>
    );
  }
  if (item.where === "server") {
    return (
      <span title="Uploaded to the densify server when you press Start, and deleted from it afterwards." className="inline-flex items-center gap-1">
        <ServerIcon className="size-3.5" />
        densify server
      </span>
    );
  }
  return null;
}

const Row = memo(function Row({
  item,
  onDownload,
  onCompare,
}: {
  item: Item;
  onDownload: (item: Item, n: number) => void;
  onCompare: (item: Item) => void;
}) {
  const d = detail(item);
  const done = item.status === "done" && item.outputSize !== undefined;
  const ratio = done ? Math.min(1, item.outputSize! / item.size) : 0;
  const grew = done && item.outputSize! > item.size;
  const e = item.estimate;
  const estimated = item.status === "ready" && item.where !== "none" && e && e.basis !== "kept" && item.category !== "jxl";
  const running = item.status === "uploading" || item.status === "working";
  const comparable = done && ((item.outputs?.[0]?.blob && item.category === "photo") || (item.frames?.length ?? 0) > 0);
  const name = baseName(item.path);

  return (
    <li className="grid grid-cols-[auto_minmax(0,1fr)_auto] items-start gap-x-3 gap-y-2 px-4 py-3 [contain-intrinsic-size:auto_76px] [content-visibility:auto] sm:grid-cols-[auto_minmax(0,1fr)_13rem_auto]">
      <span className="col-[1] row-[1] flex min-h-11 items-center">
        <StatusIcon item={item} />
      </span>
      <p className="col-[2] row-[1] flex min-h-11 min-w-0 items-center font-medium [overflow-wrap:anywhere]">
        <span>
        {item.path}
          {item.companion && <span className="font-normal text-muted"> + {baseName(item.companion.path)}</span>}
        </span>
      </p>
      {/* Full width under the buttons on a phone; beside the sizes from sm up. */}
      <div className="col-[2/4] row-[2] -mt-1.5 min-w-0 sm:col-[2]">
        <p className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-muted">
          {item.category && <span className="font-medium text-text">{CATEGORY_LABEL[item.category].replace(/s$/, "")}</span>}
          {item.status !== "detecting" && <WhereBadge item={item} />}
        </p>
        <p className={`mt-1 text-sm break-words ${d.tone === "danger" ? "text-danger" : "text-muted"}`}>{d.text}</p>
        {running && (
          <div
            className="mt-2 h-1.5 max-w-sm overflow-hidden rounded-full bg-bar-in"
            role="progressbar"
            aria-label={`${name}: ${item.status === "uploading" ? "upload" : "progress"}`}
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={item.progress != null ? Math.floor(item.progress * 100) : undefined}
          >
            <div
              className={`h-full rounded-full bg-accent ${item.progress == null ? "w-1/3 animate-pulse" : ""}`}
              style={item.progress != null ? { width: `${Math.max(2, item.progress * 100)}%` } : undefined}
            />
          </div>
        )}
      </div>

      <div className="col-[2/4] row-[3] sm:col-[3] sm:row-[1/3]">
        {estimated && (
          <div className="text-sm">
            <p className="tabular font-mono text-muted">
              {formatBytes(item.size)} → <span className="text-text">~{formatRange(e.low, e.high)}</span>
            </p>
            <p className="tabular font-mono text-xs text-muted">
              about −{formatSavedRange(item.size, e.low, e.high)}
            </p>
          </div>
        )}
        {(item.status === "ready" && !estimated) || (item.status !== "ready" && !done) ? (
          <p className="tabular font-mono text-sm text-muted">{formatBytes(item.size)}</p>
        ) : null}
        {done && (
          <div>
            <div className="flex items-baseline justify-between gap-2 text-sm">
              <span className="tabular font-mono text-muted">
                {formatBytes(item.size)} → <span className="text-text">{formatBytes(item.outputSize!)}</span>
              </span>
              {item.category !== "jxl" && (
                <span className="tabular font-mono font-semibold text-accent">−{formatSaved(item.size, item.outputSize!).replace(">", "")}</span>
              )}
            </div>
            {!grew && item.category !== "jxl" && (
              <div
                className="mt-1 h-1.5 overflow-hidden rounded-full bg-bar-in"
                role="img"
                aria-label={`Output is ${Math.round(ratio * 100)}% of the original size`}
              >
                <div className="h-full rounded-full bg-accent" style={{ width: `${Math.max(1, ratio * 100)}%` }} />
              </div>
            )}
            {item.quality && (
              <div className="mt-1.5">
                <Stamp q={item.quality} />
              </div>
            )}
          </div>
        )}
      </div>

      <div className="col-[3] row-[1] flex gap-2 sm:col-[4] sm:row-[1/3]">
        {comparable && (
          <button
            type="button"
            onClick={() => onCompare(item)}
            aria-label={`Compare ${name} with the original`}
            title="Compare with the original"
            className="inline-flex size-11 cursor-pointer items-center justify-center rounded-md border border-border-strong transition-colors hover:bg-surface-2"
          >
            <CompareIcon />
          </button>
        )}
        {done &&
          (item.outputs ?? []).map((o, n) => (
            <button
              key={o.name}
              type="button"
              onClick={() => onDownload(item, n)}
              aria-label={`Download ${o.name}`}
              title={`Download ${o.name} (${formatBytes(o.size)})`}
              className="inline-flex size-11 cursor-pointer items-center justify-center rounded-md border border-border-strong transition-colors hover:bg-surface-2"
            >
              <DownloadIcon />
            </button>
          ))}
      </div>
    </li>
  );
});

export function FileList({
  items,
  onDownload,
  onCompare,
}: {
  items: Item[];
  onDownload: (item: Item, n: number) => void;
  onCompare: (item: Item) => void;
}) {
  return (
    <ul aria-label="Files" className="divide-y divide-border overflow-hidden rounded-xl border border-border bg-surface">
      {items.map((item) => (
        <Row key={item.id} item={item} onDownload={onDownload} onCompare={onCompare} />
      ))}
    </ul>
  );
}

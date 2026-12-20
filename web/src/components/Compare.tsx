"use client";
// Before/after comparison: the original on the left of the divider, the
// result on the right. Photos made here are decoded in a worker (browsers
// can't show JPEG XL); server results come as PNG frames it saved.
import { useCallback, useEffect, useRef, useState, type KeyboardEvent, type PointerEvent, type ReactNode } from "react";
import type { Frame } from "@/lib/batch";
import type { Decoded } from "@/lib/engine";
import { formatBytes, formatClock } from "@/lib/format";
import { url } from "@/lib/server";
import { Spinner, XIcon } from "./Icons";


export type CompareSource =
  | { kind: "image"; name: string; original: File; result: Blob; decode: (b: Blob) => Promise<Decoded> }
  | { kind: "frames"; name: string; video: boolean; frames: Frame[]; before: number; after: number };

/** Long side of what's drawn: larger photos are scaled down to keep memory sane. */
const MAX_SIDE = 4096;

type Pair = { before: ImageBitmap | null; after: ImageBitmap; width: number; height: number; scale: number };

function useDecoded(source: CompareSource | null) {
  // Tagged with its source, so a new source starts out empty.
  const [state, setState] = useState<{ of?: CompareSource; pair?: Pair; error?: string }>({});
  useEffect(() => {
    if (source?.kind !== "image") return;
    let live = true;
    let made: Pair | undefined;
    const close = (p?: Pair) => {
      p?.before?.close();
      p?.after.close();
    };
    (async () => {
      const d = await source.decode(source.result);
      const scale = Math.min(1, MAX_SIDE / Math.max(d.width, d.height));
      const size = { resizeWidth: Math.round(d.width * scale), resizeHeight: Math.round(d.height * scale) };
      const resize = scale < 1 ? { ...size, resizeQuality: "high" as const } : {};
      const after = await createImageBitmap(new ImageData(new Uint8ClampedArray(d.rgba), d.width, d.height), resize);
      // TIFF and a few others can't be shown by browsers: then only the result is.
      const before = await createImageBitmap(source.original, { ...size, resizeQuality: "high" }).catch(() => null);
      made = { before, after, width: size.resizeWidth, height: size.resizeHeight, scale };
      if (live) setState({ of: source, pair: made });
      else close(made);
    })().catch((e: unknown) => live && setState({ of: source, error: String(e instanceof Error ? e.message : e) }));
    return () => {
      live = false;
      close(made);
    };
  }, [source]);
  return state.of === source ? state : {};
}

function Bitmap({ bitmap, label }: { bitmap: ImageBitmap; label: string }) {
  const ref = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    const c = ref.current;
    if (!c) return;
    c.width = bitmap.width;
    c.height = bitmap.height;
    c.getContext("2d")?.drawImage(bitmap, 0, 0);
  }, [bitmap]);
  return <canvas ref={ref} role="img" aria-label={label} className="absolute inset-0 size-full" />;
}

export function Compare({ source, onClose }: { source: CompareSource | null; onClose: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const opener = useRef<Element | null>(null);
  const stage = useRef<HTMLDivElement>(null);
  const dragging = useRef(false);
  const [pos, setPos] = useState(50);
  const [actual, setActual] = useState(false);
  const [frame, setFrame] = useState(0);
  const [frameSize, setFrameSize] = useState<{ w: number; h: number } | null>(null);
  const decoded = useDecoded(source);

  useEffect(() => {
    const d = dialog.current;
    if (!d) return;
    if (source && !d.open) {
      opener.current = document.activeElement;
      setPos(50);
      setFrame(source.kind === "frames" ? Math.floor((source.frames.length - 1) / 2) : 0);
      setFrameSize(null);
      d.showModal();
    } else if (!source && d.open) {
      d.close();
    }
  }, [source]);

  const closed = useCallback(() => {
    onClose();
    if (opener.current instanceof HTMLElement) opener.current.focus();
  }, [onClose]);

  const fromX = (clientX: number) => {
    const r = stage.current?.getBoundingClientRect();
    if (!r || r.width === 0) return;
    setPos(Math.min(100, Math.max(0, ((clientX - r.left) / r.width) * 100)));
  };
  const down = (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    dragging.current = true;
    fromX(e.clientX);
  };
  const move = (e: PointerEvent<HTMLDivElement>) => dragging.current && fromX(e.clientX);
  const up = () => {
    dragging.current = false;
  };
  const key = (e: KeyboardEvent<HTMLDivElement>) => {
    const step = e.shiftKey ? 10 : 1;
    const next: Record<string, number> = {
      ArrowLeft: pos - step,
      ArrowDown: pos - step,
      ArrowRight: pos + step,
      ArrowUp: pos + step,
      PageDown: pos - 10,
      PageUp: pos + 10,
      Home: 0,
      End: 100,
    };
    if (!(e.key in next)) return;
    e.preventDefault();
    setPos(Math.min(100, Math.max(0, Math.round(next[e.key]))));
  };

  let width = 0;
  let height = 0;
  let layers: { before: ReactNode; after: ReactNode } | null = null;
  let message: ReactNode = null;
  let info = "";
  if (source?.kind === "image") {
    const p = decoded.pair;
    if (decoded.error) {
      message = (
        <p role="alert" className="p-6 text-sm text-danger">
          This comparison couldn&apos;t be shown: {decoded.error}
        </p>
      );
    } else if (!p) {
      message = (
        <p role="status" className="flex items-center gap-2 p-6 text-sm text-muted">
          <Spinner /> Decoding the JPEG XL…
        </p>
      );
    } else {
      width = p.width;
      height = p.height;
      const shown = p.scale < 1 ? `, shown at ${Math.round(p.scale * 100)}%` : "";
      info = `${Math.round(p.width / p.scale)} × ${Math.round(p.height / p.scale)}${shown} · ${formatBytes(source.original.size)} → ${formatBytes(source.result.size)}`;
      layers = {
        before: p.before ? (
          <Bitmap bitmap={p.before} label="Original" />
        ) : (
          <div className="absolute inset-0 flex items-center justify-center bg-surface-2 p-4 text-center text-sm text-muted">
            This browser can&apos;t display the original&apos;s format
          </div>
        ),
        after: <Bitmap bitmap={p.after} label="Compressed result" />,
      };
    }
  } else if (source?.kind === "frames") {
    const f = source.frames[frame] ?? source.frames[0];
    width = frameSize?.w ?? 16;
    height = frameSize?.h ?? 9;
    const at = source.video && f.at != null ? `Frame at ${formatClock(f.at)} · ` : "";
    const dims = frameSize ? `${frameSize.w} × ${frameSize.h} · ` : "";
    info = `${at}${dims}${formatBytes(source.before)} → ${formatBytes(source.after)}`;
    layers = {
      before: <img src={url(f.before)} alt="Original" draggable={false} className="absolute inset-0 size-full" />,
      after: (
        <img
          src={url(f.after)}
          alt="Compressed result"
          draggable={false}
          onLoad={(e) => setFrameSize({ w: e.currentTarget.naturalWidth, h: e.currentTarget.naturalHeight })}
          className="absolute inset-0 size-full"
        />
      ),
    };
  }

  return (
    <dialog
      ref={dialog}
      onClose={closed}
      aria-labelledby="compare-title"
      className="m-auto w-[calc(100%-1rem)] max-w-6xl rounded-xl border border-border bg-surface p-0 text-text shadow-2xl backdrop:bg-black/70 sm:w-[calc(100%-3rem)]"
    >
      {source && (
        <div className="flex max-h-[calc(100dvh-2rem)] flex-col">
          <header className="flex items-start justify-between gap-3 border-b border-border px-4 py-3">
            <div className="min-w-0">
              <h2 id="compare-title" className="font-semibold [overflow-wrap:anywhere]">
                Compare {source.name}
              </h2>
              {info && <p className="tabular font-mono text-xs text-muted">{info}</p>}
            </div>
            <button
              type="button"
              onClick={() => dialog.current?.close()}
              aria-label="Close comparison"
              className="inline-flex size-11 shrink-0 cursor-pointer items-center justify-center rounded-md border border-border-strong hover:bg-surface-2"
            >
              <XIcon className="size-5" />
            </button>
          </header>

          <div className="flex flex-wrap items-center gap-x-4 gap-y-2 border-b border-border px-4 py-2 text-sm">
            {source.kind === "frames" && source.frames.length > 1 && (
              <div role="group" aria-label="Frame" className="inline-flex rounded-lg border border-border bg-surface-2 p-1">
                {source.frames.map((f, n) => (
                  <button
                    key={f.before}
                    type="button"
                    aria-pressed={n === frame}
                    onClick={() => {
                      setFrame(n);
                      setFrameSize(null);
                    }}
                    className="min-h-11 min-w-14 cursor-pointer rounded-md px-3 font-mono text-muted aria-pressed:bg-accent-soft aria-pressed:text-accent"
                  >
                    {f.at != null ? formatClock(f.at) : n + 1}
                  </button>
                ))}
              </div>
            )}
            <div role="group" aria-label="Zoom" className="inline-flex rounded-lg border border-border bg-surface-2 p-1">
              {[
                [false, "Fit"],
                [true, "Actual size"],
              ].map(([v, label]) => (
                <button
                  key={String(label)}
                  type="button"
                  aria-pressed={actual === v}
                  onClick={() => setActual(v as boolean)}
                  className="min-h-11 cursor-pointer rounded-md px-3 text-muted aria-pressed:bg-accent-soft aria-pressed:text-accent"
                >
                  {label}
                </button>
              ))}
            </div>
            <p className="text-xs text-muted">Drag the image, or focus the divider and use the arrow keys.</p>
          </div>

          <div className={`min-h-0 flex-1 bg-bg p-2 sm:p-4 ${actual ? "overflow-auto" : "overflow-hidden"}`}>
            {!layers ? (
              message
            ) : (
              <div
                ref={stage}
                onPointerDown={down}
                onPointerMove={move}
                onPointerUp={up}
                onPointerCancel={up}
                className={`relative mx-auto cursor-ew-resize select-none ${actual ? "touch-pan-x touch-pan-y" : "touch-pan-y"}`}
                style={{
                  aspectRatio: `${width} / ${height}`,
                  width: actual ? `${width}px` : `min(100%, calc((100dvh - 15rem) * ${width / height}))`,
                }}
              >
                {layers.after}
                <div className="absolute inset-0" style={{ clipPath: `inset(0 ${100 - pos}% 0 0)` }}>
                  {layers.before}
                </div>
                <span className="pointer-events-none absolute top-2 left-2 rounded bg-black/65 px-2 py-0.5 text-xs font-medium text-white">
                  Original
                </span>
                <span className="pointer-events-none absolute top-2 right-2 rounded bg-black/65 px-2 py-0.5 text-xs font-medium text-white">
                  densify
                </span>
                <div className="pointer-events-none absolute inset-y-0 w-0.5 -translate-x-1/2 bg-white shadow-[0_0_0_1px_rgb(0_0_0/0.4)]" style={{ left: `${pos}%` }} />
                <div
                  role="slider"
                  tabIndex={0}
                  aria-label="Divider between original and result"
                  aria-valuemin={0}
                  aria-valuemax={100}
                  aria-valuenow={Math.round(pos)}
                  aria-valuetext={`${Math.round(pos)}% original`}
                  onKeyDown={key}
                  className="absolute top-1/2 flex size-11 -translate-x-1/2 -translate-y-1/2 touch-none items-center justify-center rounded-full border-2 border-white bg-black/60 text-white shadow-lg"
                  style={{ left: `${pos}%` }}
                >
                  <svg aria-hidden="true" viewBox="0 0 24 24" className="size-5" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                    <path d="m9 7-5 5 5 5M15 7l5 5-5 5" />
                  </svg>
                </div>
              </div>
            )}
          </div>
        </div>
      )}
    </dialog>
  );
}

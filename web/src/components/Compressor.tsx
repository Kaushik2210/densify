"use client";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { zipSync } from "fflate";
import type { Picked } from "@/lib/collect";
import { formatBytes, formatSaved, outputName } from "@/lib/format";
import { findLivePhotos } from "@/lib/live";
import { Pool, type CodecState } from "@/lib/pool";
import type { JobResult, Settings } from "@/lib/protocol";
import { Controls } from "./Controls";
import { DropZone } from "./DropZone";
import { DownloadIcon, Spinner } from "./Icons";
import { ResultList, type Item } from "./ResultList";

const DEFAULTS: Settings = { mode: "visual", distance: 1.0, effort: 5, minGain: 0, stripGps: false };

function modeLabel(s: Settings) {
  return s.mode === "exact" ? "exact" : `visual d${s.distance.toFixed(1)}`;
}

function save(blob: Blob, name: string) {
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = name.split("/").pop() ?? name;
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
}

export function Compressor() {
  const [settings, setSettings] = useState<Settings>(DEFAULTS);
  const [items, setItems] = useState<Item[]>([]);
  const [codec, setCodec] = useState<{ state: CodecState; reason?: string }>({ state: "idle" });
  const [zipping, setZipping] = useState(false);
  const pool = useRef<Pool | null>(null);
  const nextId = useRef(1);
  const taken = useRef(new Set<string>());

  const onResult = useCallback((r: JobResult) => {
    setItems((list) =>
      list.map((it) => {
        if (it.id !== r.id) return it;
        if (r.status === "done") {
          const outName = outputName(it.path, r.ext, taken.current);
          taken.current.add(outName);
          return {
            ...it,
            status: "done",
            output: new Blob([r.data], { type: r.ext === "jpg" ? "image/jpeg" : "image/jxl" }),
            outName,
            outputSize: r.data.byteLength,
            method: r.method,
            verification: r.verification,
            score: r.score,
            hashVerified: r.hashVerified,
            ms: r.ms,
          };
        }
        if (r.status === "nogain") return { ...it, status: "nogain", outputSize: r.outputSize, ms: r.ms };
        return { ...it, status: r.status, reason: r.reason, ms: r.ms };
      }),
    );
  }, []);

  const getPool = useCallback(() => {
    pool.current ??= new Pool(
      Pool.defaultSize(),
      onResult,
      (id) => setItems((list) => list.map((it) => (it.id === id ? { ...it, status: "working" } : it))),
      (state, reason) => setCodec({ state, reason }),
    );
    return pool.current;
  }, [onResult]);

  useEffect(() => () => pool.current?.dispose(), []);

  const add = useCallback(
    async (picked: Picked[]) => {
      if (picked.length === 0) return;
      const s = settings;
      const added: Item[] = picked.map(({ file, path }) => ({
        id: nextId.current++,
        path,
        file,
        size: file.size,
        status: "queued",
        modeLabel: modeLabel(s),
      }));
      setItems((list) => [...list, ...added]);
      // A Live Photo's still and video stay together: neither is compressed
      // on its own here.
      const pairs = await findLivePhotos(picked);
      if (pairs.size > 0) {
        const reason = (i: number) =>
          `Live Photo with ${picked[pairs.get(i)!].path.split("/").pop()}: processed as a pair by the densify server or CLI, so the two stay linked`;
        const paired = new Map([...pairs.keys()].map((i) => [added[i].id, reason(i)]));
        setItems((list) =>
          list.map((it) => (paired.has(it.id) ? { ...it, status: "skipped", reason: paired.get(it.id) } : it)),
        );
      }
      const p = getPool();
      added.forEach((it, i) => pairs.has(i) || p.add(it.id, it.file, s));
    },
    [settings, getPool],
  );

  // Paste images from the clipboard.
  useEffect(() => {
    const onPaste = (e: ClipboardEvent) => {
      const files = [...(e.clipboardData?.files ?? [])];
      if (files.length) add(files.map((file, i) => ({ file, path: file.name || `pasted-${i + 1}.png` })));
    };
    window.addEventListener("paste", onPaste);
    return () => window.removeEventListener("paste", onPaste);
  }, [add]);

  const stats = useMemo(() => {
    const by = (s: Item["status"]) => items.filter((i) => i.status === s);
    const done = by("done").filter((i) => i.verification !== "restored");
    const pending = items.filter((i) => i.status === "queued" || i.status === "working").length;
    const inBytes = done.reduce((a, i) => a + i.size, 0);
    const outBytes = done.reduce((a, i) => a + (i.outputSize ?? 0), 0);
    return {
      pending,
      done: by("done").length,
      kept: by("nogain").length + by("skipped").length + by("failed").length,
      failed: by("failed").length,
      inBytes,
      outBytes,
    };
  }, [items]);

  // Warn before leaving mid-batch.
  useEffect(() => {
    if (stats.pending === 0) return;
    const warn = (e: BeforeUnloadEvent) => e.preventDefault();
    window.addEventListener("beforeunload", warn);
    return () => window.removeEventListener("beforeunload", warn);
  }, [stats.pending]);

  const stop = () => {
    const ids = new Set(pool.current?.cancelQueued() ?? []);
    setItems((list) => list.map((it) => (ids.has(it.id) ? { ...it, status: "cancelled" } : it)));
  };

  const clear = () => {
    pool.current?.dispose();
    pool.current = null;
    taken.current.clear();
    setItems([]);
    setCodec({ state: "idle" });
  };

  const downloadAll = async () => {
    setZipping(true);
    try {
      const files: Record<string, [Uint8Array, { level: 0 }]> = {};
      for (const it of items) {
        if (it.status === "done" && it.output && it.outName) {
          files[it.outName] = [new Uint8Array(await it.output.arrayBuffer()), { level: 0 }];
        }
      }
      const stamp = new Date().toISOString().slice(0, 16).replace(/[-:T]/g, "");
      save(new Blob([zipSync(files)], { type: "application/zip" }), `densify-${stamp}.zip`);
    } finally {
      setZipping(false);
    }
  };

  const total = items.length;
  const finished = total > 0 && stats.pending === 0;
  const live = finished
    ? `Finished ${total} ${total === 1 ? "file" : "files"}: ${stats.done} compressed, ${stats.kept} kept as originals.`
    : "";

  return (
    <div className="space-y-6">
      <Controls settings={settings} onChange={setSettings} />
      {total > 0 && items.some((i) => i.modeLabel !== modeLabel(settings)) && (
        <p className="text-sm text-muted">New settings apply to files you add next.</p>
      )}

      <DropZone onFiles={add} compact={total > 0} />

      {codec.state === "loading" && (
        <p role="status" className="flex items-center gap-2 text-sm text-muted">
          <Spinner /> Loading the codec (about 7 MB, once)…
        </p>
      )}
      {codec.state === "failed" && (
        <div role="alert" className="rounded-lg border border-danger/40 bg-danger-soft p-4 text-sm">
          <p className="font-medium text-danger">The codec couldn&apos;t start in this browser.</p>
          <p className="mt-1 text-muted">{codec.reason}</p>
          <button
            type="button"
            onClick={clear}
            className="mt-3 inline-flex min-h-11 cursor-pointer items-center rounded-md border border-border-strong bg-surface px-4 font-medium hover:bg-surface-2"
          >
            Reset and try again
          </button>
        </div>
      )}

      {total > 0 && (
        <section aria-labelledby="results-heading" className="space-y-3">
          <div className="flex flex-wrap items-end justify-between gap-3">
            <div>
              <h2 id="results-heading" className="text-base font-semibold">
                {finished ? "Results" : `Working… ${total - stats.pending} of ${total}`}
              </h2>
              <p className="tabular font-mono text-sm text-muted">
                {formatBytes(stats.inBytes)} → {formatBytes(stats.outBytes)}
                {stats.inBytes > 0 && (
                  <>
                    {" "}
                    · saved <span className="font-semibold text-accent">{formatBytes(stats.inBytes - stats.outBytes)}</span> (
                    {formatSaved(stats.inBytes, stats.outBytes)})
                  </>
                )}
              </p>
            </div>
            <div className="flex flex-wrap gap-2">
              {stats.pending > 0 && (
                <button
                  type="button"
                  onClick={stop}
                  className="min-h-11 cursor-pointer rounded-md border border-border-strong bg-surface px-4 text-sm font-medium hover:bg-surface-2"
                >
                  Stop queued
                </button>
              )}
              {stats.pending === 0 && (
                <button
                  type="button"
                  onClick={clear}
                  className="min-h-11 cursor-pointer rounded-md border border-border-strong bg-surface px-4 text-sm font-medium hover:bg-surface-2"
                >
                  Clear list
                </button>
              )}
              <button
                type="button"
                onClick={downloadAll}
                disabled={stats.done === 0 || zipping}
                className="inline-flex min-h-11 cursor-pointer items-center gap-2 rounded-md bg-accent px-4 text-sm font-medium text-accent-fg hover:bg-accent-hover disabled:cursor-not-allowed disabled:opacity-50"
              >
                {zipping ? <Spinner /> : <DownloadIcon className="size-4" />}
                Download all{stats.done > 0 ? ` (${stats.done})` : ""} as .zip
              </button>
            </div>
          </div>
          <ResultList items={items} onDownload={(it) => it.output && it.outName && save(it.output, it.outName)} />
          {finished && stats.done > 0 && (
            <p className="text-sm text-muted">
              JPEG XL opens in Safari, Photoshop, GIMP, Affinity and most photo tools. Keep exact-mode files and you
              can always get the original JPEG back by dropping them here.
            </p>
          )}
        </section>
      )}

      <p aria-live="polite" className="sr-only">
        {live}
      </p>
    </div>
  );
}

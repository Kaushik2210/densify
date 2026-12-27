"use client";
import { useCallback, useEffect, useMemo, useState } from "react";
import { type Item, outcome, unsaved } from "@/lib/batch";
import type { Picked } from "@/lib/collect";
import { warmUp } from "@/lib/codec";
import { getBatch, type View } from "@/lib/engine";
import { useFocusAfter } from "@/lib/focus";
import { useRunTitle, useScreenOn } from "@/lib/run";
import { ClearButton } from "./ClearButton";
import { DropZone } from "./DropZone";
import { FileList } from "./FileList";
import { DownloadIcon, Spinner } from "./Icons";

const EMPTY: View = { items: [], detecting: 0, codec: { state: "idle" } };
const button =
  "inline-flex min-h-11 cursor-pointer items-center gap-2 rounded-md border border-border-strong bg-surface px-4 text-sm font-medium hover:bg-surface-2";

export function Restorer() {
  const batch = useMemo(() => getBatch("restore"), []);
  const [view, setView] = useState<View>(EMPTY);
  const [zipping, setZipping] = useState(false);
  useEffect(() => batch.attach(setView), [batch]);
  useEffect(warmUp, []);

  const add = useCallback((picked: Picked[]) => void batch.add(picked), [batch]);
  const onDownload = useCallback((it: Item, n: number) => batch.download(it, n), [batch]);
  const { items, codec } = view;
  const o = useMemo(() => outcome(items), [items]);
  useRunTitle(o.started - o.running, o.started);
  useScreenOn(o.running > 0);
  const focusOn = useFocusAfter();
  const clear = useCallback(() => {
    batch.clear();
    focusOn("[data-drop-primary]");
  }, [batch, focusOn]);
  const restored = o.restored;
  const finished = o.started > 0 && o.running === 0 && view.detecting === 0;

  return (
    <div className="space-y-6">
      <DropZone
        onFiles={add}
        compact={items.length > 0}
        title="Drop .jxl files made in exact mode"
        more="Drop more .jxl files here, or"
        hint={
          <>
            Each JPEG is rebuilt in this browser and checked against the BLAKE3 hash recorded when it was compressed.
            Nothing is uploaded.
          </>
        }
        accept=".jxl,image/jxl"
      />
      {codec.state === "loading" && (
        <p role="status" className="flex items-center gap-2 text-sm text-muted">
          <Spinner /> Loading the codec (once)…
        </p>
      )}
      {codec.state === "failed" && (
        <p role="alert" className="text-sm text-danger">
          The codec couldn&apos;t start in this browser: {codec.reason}
        </p>
      )}
      {items.length > 0 && (
        <section aria-labelledby="restored-heading" className="space-y-3">
          <div className="flex flex-wrap items-end justify-between gap-3">
            <div>
              <h2 id="restored-heading" className="text-base font-semibold">
                {finished ? "Restored" : "Restoring…"}
              </h2>
              <p className="text-sm text-muted">
                {restored} of {items.length} restored to their original JPEG
                {o.kept + o.failed > 0 ? `, ${o.kept + o.failed} couldn't be` : ""}
              </p>
            </div>
            <div className="flex gap-2">
              {finished && <ClearButton unsaved={unsaved(items)} onClear={clear} className={button} />}
              {restored > 0 && (
                <button
                  type="button"
                  disabled={zipping}
                  onClick={async () => {
                    setZipping(true);
                    try {
                      await batch.zipDevice();
                    } finally {
                      setZipping(false);
                    }
                  }}
                  className="inline-flex min-h-11 cursor-pointer items-center gap-2 rounded-md bg-accent px-4 text-sm font-medium text-accent-fg hover:bg-accent-hover disabled:opacity-50"
                >
                  {zipping ? <Spinner /> : <DownloadIcon className="size-4" />}
                  Download all ({restored}) .zip
                </button>
              )}
            </div>
          </div>
          <FileList items={items} onDownload={onDownload} onCompare={() => undefined} />
        </section>
      )}
      <p aria-live="polite" className="sr-only">
        {finished ? `Finished: ${restored} restored.` : ""}
      </p>
    </div>
  );
}

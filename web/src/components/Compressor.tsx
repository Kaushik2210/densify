"use client";
import { useCallback, useEffect, useMemo, useState, useSyncExternalStore } from "react";
import { type Item, isRunning, isWaiting, outcome, plan, summarize, timeLeft, totals, unsaved } from "@/lib/batch";
import type { Picked } from "@/lib/collect";
import { warmUp } from "@/lib/codec";
import { getBatch, type View } from "@/lib/engine";
import { baseName, formatBytes, formatLeft, formatSaved } from "@/lib/format";
import { CATEGORY_ORDER, SERVER_CATEGORIES } from "@/lib/media";
import type { Settings } from "@/lib/protocol";
import { useFocusAfter } from "@/lib/focus";
import { useNow, useRunTitle, useScreenOn } from "@/lib/run";
import { SERVER, type ServerInfo, serverInfo } from "@/lib/server";
import { PHOTOS_ONLY, SOURCE } from "@/lib/site";
import { Analysis } from "./Analysis";
import { ClearButton } from "./ClearButton";
import { Compare, type CompareSource } from "./Compare";
import { DropZone } from "./DropZone";
import { FileList } from "./FileList";
import { DownloadIcon, Spinner } from "./Icons";
import { SettingsPanel } from "./Settings";

const noSubscribe = () => () => {};
/** Bytes of photos left that take a while: about two large ones. */
const LONG_RUN = 20e6;
const EMPTY: View = { items: [], detecting: 0, codec: { state: "idle" } };

const button =
  "inline-flex min-h-11 cursor-pointer items-center gap-2 rounded-md border border-border-strong bg-surface px-4 text-sm font-medium hover:bg-surface-2 disabled:cursor-not-allowed disabled:opacity-50";
const primary =
  "inline-flex min-h-11 cursor-pointer items-center gap-2 rounded-md bg-accent px-4 text-sm font-medium text-accent-fg hover:bg-accent-hover disabled:cursor-not-allowed disabled:opacity-50";

export function Compressor() {
  const batch = useMemo(() => getBatch("compress"), []);
  const [view, setView] = useState<View>(EMPTY);
  const [settings, setSettings] = useState<Settings>(() => batch.getSettings());
  const [server, setServer] = useState<ServerInfo | null | undefined>(undefined);
  // Only known in the browser: the page is prerendered without it.
  const host = useSyncExternalStore(
    noSubscribe,
    () => (SERVER ? new URL(SERVER).host : window.location.host),
    () => "",
  );
  const [compare, setCompare] = useState<CompareSource | null>(null);
  const [zipping, setZipping] = useState(false);
  const [notice, setNotice] = useState("");

  useEffect(() => batch.attach(setView), [batch]);
  useEffect(warmUp, []);

  const [checking, setChecking] = useState(false);
  const found = useCallback(
    (info: ServerInfo | null) => {
      setServer(info);
      batch.setServer(info);
    },
    [batch],
  );
  const check = useCallback(async () => {
    setChecking(true);
    const info = await serverInfo();
    setChecking(false);
    found(info);
  }, [found]);

  useEffect(() => {
    let live = true;
    void serverInfo().then((info) => live && found(info));
    return () => {
      live = false;
    };
  }, [found]);

  const changeSettings = (s: Settings) => {
    setSettings(s);
    batch.setSettings(s);
  };

  const add = useCallback((picked: Picked[]) => void batch.add(picked), [batch]);

  // Paste images from the clipboard.
  useEffect(() => {
    const onPaste = (e: ClipboardEvent) => {
      const files = [...(e.clipboardData?.files ?? [])];
      if (files.length) add(files.map((file, i) => ({ file, path: file.name || `pasted-${i + 1}.png` })));
    };
    window.addEventListener("paste", onPaste);
    return () => window.removeEventListener("paste", onPaste);
  }, [add]);

  const { items, detecting, codec } = view;
  const rows = useMemo(() => summarize(items, CATEGORY_ORDER), [items]);
  const total = useMemo(() => totals(rows), [rows]);
  const waiting = useMemo(() => plan(items), [items]);
  const o = useMemo(() => outcome(items), [items]);
  const running = o.running > 0;
  const now = useNow(running);
  const left = running ? timeLeft(items, now) : undefined;
  const loose = unsaved(items);
  useRunTitle(o.started - o.running, o.started);
  useScreenOn(running);
  // Worth saying when there's time to go and look at something else.
  const big = items.reduce((sum, it) => sum + (it.where === "device" && isRunning(it.status) ? it.size : 0), 0) > LONG_RUN;

  const focusOn = useFocusAfter();
  const start = useCallback(() => {
    batch.start();
    focusOn("#results-heading");
  }, [batch, focusOn]);
  const clear = useCallback(() => {
    batch.clear();
    focusOn("[data-drop-primary]");
  }, [batch, focusOn]);
  const done = (where: Item["where"]) => items.filter((it) => it.status === "done" && it.where === where).length;
  const deviceDone = done("device");
  const serverDone = done("server");
  const usesServer = items.some((it) => it.where === "server");
  const noServer =
    server === null && items.some((it) => isWaiting(it.status) && it.category && SERVER_CATEGORIES.has(it.category));

  const onCompare = useCallback(
    (it: Item) => {
      const out = it.outputs?.[0];
      const name = baseName(it.path);
      if (it.where === "device" && out?.blob) {
        setCompare({ kind: "image", name, original: it.file, result: out.blob, decode: (b) => batch.decode(b) });
      } else if (it.frames?.length) {
        setCompare({
          kind: "frames",
          name,
          video: it.category !== "heic",
          frames: it.frames,
          before: it.size,
          after: it.outputSize ?? 0,
        });
      }
    },
    [batch],
  );
  const onDownload = useCallback((it: Item, n: number) => batch.download(it, n), [batch]);

  const zipDevice = async () => {
    setZipping(true);
    setNotice("");
    try {
      await batch.zipDevice();
    } catch (e) {
      setNotice(`The ZIP couldn't be saved: ${String(e instanceof Error ? e.message : e)}`);
    } finally {
      setZipping(false);
    }
  };

  const finished = o.started > 0 && o.running === 0 && waiting.waiting === 0;
  const live = finished
    ? `Finished: ${o.done} compressed${o.restored ? `, ${o.restored} restored` : ""}, ${o.kept} kept as ${o.kept === 1 ? "it was" : "they were"}${o.failed ? `, ${o.failed} failed` : ""}.`
    : "";
  const hours = server?.retention_hours;

  return (
    <div className="space-y-6">
      <SettingsPanel settings={settings} onChange={changeSettings} />

      <DropZone onFiles={add} compact={items.length > 0} />

      {codec.state === "loading" && (
        <p role="status" className="flex items-center gap-2 text-sm text-muted">
          <Spinner /> Loading the codec (once)…
        </p>
      )}
      {codec.state === "failed" && (
        <div role="alert" className="rounded-lg border border-danger/40 bg-danger-soft p-4 text-sm">
          <p className="font-medium text-danger">The codec couldn&apos;t start in this browser.</p>
          <p className="mt-1 text-muted">{codec.reason}</p>
          <button type="button" onClick={clear} className={`${button} mt-3`}>
            Reset and try again
          </button>
        </div>
      )}

      {noServer && PHOTOS_ONLY && (
        <div className="rounded-lg border border-warn/40 bg-warn-soft p-4 text-sm">
          <p className="font-medium">This site only does photos</p>
          <p className="mt-1 text-muted">
            Video, HEIC, Live Photos and Motion Photos need tools a browser doesn&apos;t have, so they stay as they are here.
            To compress them, run densify on your own computer
            {SOURCE && (
              <>
                :{" "}
                <a href={`${SOURCE}#run-it`} className="text-text underline">
                  how to get it
                </a>
              </>
            )}
            .
          </p>
        </div>
      )}
      {noServer && !PHOTOS_ONLY && (
        <div className="rounded-lg border border-warn/40 bg-warn-soft p-4 text-sm">
          <p className="font-medium">Video and phone media need the densify server</p>
          <p className="mt-1 text-muted">
            Browsers can&apos;t encode AV1 to a VMAF target or decode HEVC, so these files go to a densify server you run.
            None answered at <span className="font-mono">{host}</span>. Start one with{" "}
            <code className="font-mono text-text">docker compose up</code>, or use the CLI:{" "}
            <code className="font-mono text-text">densify compress ./DCIM</code>. Photos still work here.
          </p>
          <button type="button" onClick={check} disabled={checking} className={`${button} mt-3`}>
            {checking && <Spinner />}
            Check again
          </button>
        </div>
      )}

      {waiting.waiting > 0 && (
        <Analysis
          rows={rows}
          total={total}
          plan={waiting}
          detecting={detecting > 0}
          serverHost={host}
          onStart={start}
          onClear={clear}
        />
      )}

      {o.started > 0 && (
        <section aria-labelledby="results-heading" className="space-y-3">
          <div className="flex flex-wrap items-end justify-between gap-3">
            <div>
              <h2 id="results-heading" tabIndex={-1} className="text-base font-semibold">
                {running ? `Working… ${o.started - o.running} of ${o.started} finished` : "Results"}
                {left !== undefined && <span className="font-normal text-muted">, {formatLeft(left)}</span>}
              </h2>
              {o.done > 0 && (
                <p className="tabular font-mono text-sm text-muted">
                  Saved <span className="font-semibold text-accent">{formatBytes(o.inBytes - o.outBytes)}</span> (
                  {formatSaved(o.inBytes, o.outBytes)}) · {formatBytes(o.inBytes)} → {formatBytes(o.outBytes)}
                </p>
              )}
              <p className="text-sm text-muted">
                {[
                  `${o.done} compressed`,
                  o.restored ? `${o.restored} restored` : "",
                  `${o.kept} kept as ${o.kept === 1 ? "it was" : "they were"}`,
                  o.failed ? `${o.failed} failed` : "",
                ]
                  .filter(Boolean)
                  .join(" · ")}
              </p>
            </div>
            <div className="flex flex-wrap gap-2">
              {o.running > 0 && (
                <button type="button" onClick={() => batch.stop()} className={button}>
                  Stop
                </button>
              )}
              {o.running === 0 && <ClearButton unsaved={loose} onClear={clear} className={button} />}
              {deviceDone > 0 && (
                <button type="button" onClick={zipDevice} disabled={zipping} className={serverDone ? button : primary}>
                  {zipping ? <Spinner /> : <DownloadIcon className="size-4" />}
                  {serverDone ? `Photos made here (${deviceDone})` : `Download all (${deviceDone})`} .zip
                </button>
              )}
              {serverDone > 0 && (
                <button type="button" onClick={() => batch.zipServer()} className={primary}>
                  <DownloadIcon className="size-4" />
                  {deviceDone ? `Server results (${serverDone})` : `Download all (${serverDone})`} .zip
                </button>
              )}
            </div>
          </div>
          {o.running > 0 && (
            <div
              role="progressbar"
              aria-label="Batch progress"
              aria-valuemin={0}
              aria-valuemax={o.started}
              aria-valuenow={o.started - o.running}
              className="h-2 overflow-hidden rounded-full bg-bar-in"
            >
              <div
                className="h-full rounded-full bg-accent transition-[width]"
                style={{ width: `${((o.started - o.running) / o.started) * 100}%` }}
              />
            </div>
          )}
          {big && (
            <p className="text-sm text-muted">
              Browsers slow down hidden tabs, so keep this one in view for full speed. In its own window, beside your other
              work, is fine.
            </p>
          )}
          {!running && loose > 0 && (
            <p className="text-sm text-muted">
              {loose === 1 ? "This result is" : `These ${loose} results are`} only in this tab until you download{" "}
              {loose === 1 ? "it" : "them"}.
            </p>
          )}
          {notice && (
            <p role="alert" className="text-sm text-danger">
              {notice}
            </p>
          )}
          {usesServer && (
            <p className="text-sm text-muted">
              Files sent to the server are deleted from it {hours ? `after ${hours} hours` : "after a while"}, 15 minutes
              after you download them, or when you clear this list.
            </p>
          )}
        </section>
      )}

      {items.length > 0 && <FileList items={items} onDownload={onDownload} onCompare={onCompare} />}

      {finished && deviceDone > 0 && (
        <p className="text-sm text-muted">
          JPEG XL opens in Safari, Photoshop, GIMP, Affinity and most photo tools. Keep exact-mode files and you can always
          get the original JPEG back on the Restore page.
        </p>
      )}

      <p aria-live="polite" className="sr-only">
        {live}
      </p>
      <Compare source={compare} onClose={() => setCompare(null)} />
    </div>
  );
}

"use client";
import type { ReactNode } from "react";
import type { Mode, Settings } from "@/lib/protocol";
import { PHOTOS_ONLY } from "@/lib/site";

const EFFORTS = [
  { value: 3, label: "Fast" },
  { value: 5, label: "Balanced" },
  { value: 7, label: "Smallest" },
];
const GAINS = [0, 0.05, 0.1, 0.2];

const MODE_HELP: Record<Mode, string> = {
  visual: `Smallest file that looks the same. Photos are scored with SSIMULACRA2${PHOTOS_ONLY ? "" : ", video is encoded to a VMAF target"}.`,
  exact: `Lossless. JPEGs come back byte-for-byte with Restore${PHOTOS_ONLY ? "" : "; video is repackaged without re-encoding"}.`,
};

const select = "h-11 w-full rounded-md border border-border bg-surface px-3 text-sm";

function Field({ id, label, help, children }: { id: string; label: string; help?: string; children: ReactNode }) {
  return (
    <div>
      <label htmlFor={id} className="mb-1.5 block text-sm font-medium">
        {label}
      </label>
      {children}
      {help && (
        <p id={`${id}-help`} className="mt-1 text-xs text-muted">
          {help}
        </p>
      )}
    </div>
  );
}

export function SettingsPanel({ settings, onChange }: { settings: Settings; onChange: (s: Settings) => void }) {
  const set = <K extends keyof Settings>(k: K, v: Settings[K]) => onChange({ ...settings, [k]: v });
  const exact = settings.mode === "exact";

  return (
    <section aria-label="Settings" className="space-y-4">
      <div className="grid gap-x-8 gap-y-5 md:grid-cols-[minmax(0,1fr)_auto]">
        <fieldset>
          <legend className="mb-2 text-sm font-medium">Mode</legend>
          <div className="inline-flex rounded-lg border border-border bg-surface-2 p-1">
            {(["visual", "exact"] as const).map((m) => (
              <label
                key={m}
                className="relative flex min-h-11 min-w-28 cursor-pointer items-center justify-center rounded-md px-4 text-sm font-medium text-muted transition-colors has-[:checked]:bg-accent-soft has-[:checked]:text-accent has-[:checked]:ring-1 has-[:checked]:ring-accent/60 hover:text-text has-[:focus-visible]:outline-2 has-[:focus-visible]:outline-[var(--focus)]"
              >
                <input
                  type="radio"
                  name="mode"
                  value={m}
                  checked={settings.mode === m}
                  onChange={() => set("mode", m)}
                  className="sr-only"
                  aria-describedby="mode-help"
                />
                {m === "visual" ? "Visual" : "Exact"}
              </label>
            ))}
          </div>
          <p id="mode-help" className="mt-2 max-w-prose text-sm text-muted">
            {MODE_HELP[settings.mode]}
          </p>
        </fieldset>

        <div className="flex flex-wrap items-start gap-x-6 gap-y-4">
          <div className={exact ? "opacity-50" : undefined}>
            <label htmlFor="distance" className="mb-1.5 flex justify-between gap-4 text-sm font-medium">
              <span>Photo distance</span>
              <output htmlFor="distance" className="tabular font-mono text-muted">
                {settings.distance.toFixed(1)}
              </output>
            </label>
            <input
              id="distance"
              type="range"
              min={0.5}
              max={3}
              step={0.1}
              value={settings.distance}
              disabled={exact}
              onChange={(e) => set("distance", Number(e.target.value))}
              aria-describedby="distance-help"
              className="h-11 w-44 cursor-pointer accent-[var(--accent)] disabled:cursor-not-allowed"
            />
            <p id="distance-help" className="flex justify-between text-xs text-muted">
              <span>closer</span>
              <span>smaller</span>
            </p>
          </div>

          <div className="w-32">
            <Field id="effort" label="Effort">
              <select id="effort" value={settings.effort} onChange={(e) => set("effort", Number(e.target.value))} className={select}>
                {EFFORTS.map((e) => (
                  <option key={e.value} value={e.value}>
                    {e.label}
                  </option>
                ))}
              </select>
            </Field>
          </div>

          <div className="w-36">
            <Field id="min-gain" label="Keep if it saves">
              <select
                id="min-gain"
                value={settings.minGain}
                onChange={(e) => set("minGain", Number(e.target.value))}
                className={select}
              >
                {GAINS.map((g) => (
                  <option key={g} value={g}>
                    {g === 0 ? "anything" : `≥ ${g * 100}%`}
                  </option>
                ))}
              </select>
            </Field>
          </div>
        </div>
      </div>

      <div className="flex flex-wrap items-center gap-x-8 gap-y-3">
        <label className="inline-flex min-h-11 cursor-pointer items-center gap-3 text-sm">
          <input
            type="checkbox"
            role="switch"
            checked={settings.stripGps}
            onChange={(e) => set("stripGps", e.target.checked)}
            aria-describedby="gps-help"
            className="peer sr-only"
          />
          <span
            aria-hidden="true"
            className="relative h-6 w-10 shrink-0 rounded-full border border-border-strong bg-surface-2 transition-colors peer-checked:border-accent peer-checked:bg-accent peer-focus-visible:outline-2 peer-focus-visible:outline-offset-2 peer-focus-visible:outline-[var(--focus)] after:absolute after:top-0.5 after:left-0.5 after:size-4.5 after:rounded-full after:bg-muted after:transition-transform peer-checked:after:translate-x-4 peer-checked:after:bg-accent-fg"
          />
          <span>
            <span className="font-medium">Strip GPS location</span>
            <span id="gps-help" className="block text-xs text-muted">
              Removes where {PHOTOS_ONLY ? "photos" : "photos and videos"} were taken. Everything else is kept.
            </span>
          </span>
        </label>
      </div>

      {!PHOTOS_ONLY && (
        <details className="group rounded-lg border border-border bg-surface">
          <summary className="flex min-h-11 cursor-pointer list-none items-center justify-between gap-3 px-4 text-sm font-medium [&::-webkit-details-marker]:hidden">
            <span>
              Video and phone media
              <span className="ml-2 font-normal text-muted">
                VMAF {settings.vmaf}, Live Photos: {LIVE[settings.livePhoto].short}, Motion Photos:{" "}
                {MOTION[settings.motionPhoto].short}, Dolby Vision: {DOLBY[settings.dolbyVision].short}
              </span>
            </span>
            <svg
              aria-hidden="true"
              viewBox="0 0 24 24"
              className="size-4 shrink-0 transition-transform group-open:rotate-180"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
              strokeLinejoin="round"
            >
              <path d="m6 9 6 6 6-6" />
            </svg>
          </summary>
          <div className="grid gap-x-6 gap-y-4 border-t border-border px-4 py-4 sm:grid-cols-2 lg:grid-cols-4">
            <div className={exact ? "opacity-50" : undefined}>
              <label htmlFor="vmaf" className="mb-1.5 flex justify-between gap-4 text-sm font-medium">
                <span>Video quality (VMAF)</span>
                <output htmlFor="vmaf" className="tabular font-mono text-muted">
                  {settings.vmaf}
                </output>
              </label>
              <input
                id="vmaf"
                type="range"
                min={90}
                max={98}
                step={1}
                value={settings.vmaf}
                disabled={exact}
                onChange={(e) => set("vmaf", Number(e.target.value))}
                aria-describedby="vmaf-help"
                className="h-11 w-full cursor-pointer accent-[var(--accent)] disabled:cursor-not-allowed"
              />
              <p id="vmaf-help" className="text-xs text-muted">
                95 is hard to tell from the original. Exact mode never re-encodes.
              </p>
            </div>
            <Field id="live-photo" label="Live Photos" help={LIVE[settings.livePhoto].help}>
              <select
                id="live-photo"
                value={settings.livePhoto}
                onChange={(e) => set("livePhoto", e.target.value as Settings["livePhoto"])}
                aria-describedby="live-photo-help"
                className={select}
              >
                {Object.entries(LIVE).map(([v, o]) => (
                  <option key={v} value={v}>
                    {o.label}
                  </option>
                ))}
              </select>
            </Field>
            <Field id="motion-photo" label="Motion Photos" help={MOTION[settings.motionPhoto].help}>
              <select
                id="motion-photo"
                value={settings.motionPhoto}
                onChange={(e) => set("motionPhoto", e.target.value as Settings["motionPhoto"])}
                aria-describedby="motion-photo-help"
                className={select}
              >
                {Object.entries(MOTION).map(([v, o]) => (
                  <option key={v} value={v}>
                    {o.label}
                  </option>
                ))}
              </select>
            </Field>
            <Field id="dolby-vision" label="Dolby Vision" help={DOLBY[settings.dolbyVision].help}>
              <select
                id="dolby-vision"
                value={settings.dolbyVision}
                onChange={(e) => set("dolbyVision", e.target.value as Settings["dolbyVision"])}
                aria-describedby="dolby-vision-help"
                className={select}
              >
                {Object.entries(DOLBY).map(([v, o]) => (
                  <option key={v} value={v}>
                    {o.label}
                  </option>
                ))}
              </select>
            </Field>
          </div>
        </details>
      )}
    </section>
  );
}

const LIVE: Record<Settings["livePhoto"], { label: string; short: string; help: string }> = {
  compress: { label: "Compress both halves", short: "both", help: "Photo and video stay linked in Photos." },
  "still-only": {
    label: "Compress the photo only",
    short: "photo only",
    help: "You get the photo back; keep your original video.",
  },
  keep: { label: "Leave as they are", short: "leave", help: "Not uploaded or changed." },
};

const MOTION: Record<Settings["motionPhoto"], { label: string; short: string; help: string }> = {
  rebuild: { label: "Rebuild as one file", short: "rebuild", help: "The video inside is re-encoded; still one file." },
  split: { label: "Split: photo + video", short: "split", help: "Two files: a JPEG XL photo and an AV1 video." },
  keep: { label: "Leave as they are", short: "leave", help: "Not uploaded or changed." },
};

const DOLBY: Record<Settings["dolbyVision"], { label: string; short: string; help: string }> = {
  skip: {
    label: "Leave as it is",
    short: "leave",
    help: "Re-encoding drops its dynamic metadata, so it isn't touched.",
  },
  "base-layer": {
    label: "Convert its base layer",
    short: "base layer",
    help: "Re-encodes the HDR10/HLG/SDR base layer to AV1; Dolby Vision is lost.",
  },
};

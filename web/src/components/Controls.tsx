"use client";
import type { Mode, Settings } from "@/lib/protocol";

const EFFORTS = [
  { value: 3, label: "Fast" },
  { value: 5, label: "Balanced" },
  { value: 7, label: "Smallest" },
];
const GAINS = [0, 0.05, 0.1, 0.2];

const MODE_HELP: Record<Mode, string> = {
  visual: "Smallest file that looks the same. Each result is scored with SSIMULACRA2.",
  exact: "Lossless. JPEGs come back byte-for-byte with densify restore; other formats keep every pixel.",
};

export function Controls({
  settings,
  onChange,
}: {
  settings: Settings;
  onChange: (s: Settings) => void;
}) {
  const set = <K extends keyof Settings>(k: K, v: Settings[K]) => onChange({ ...settings, [k]: v });

  return (
    <section aria-label="Compression settings" className="grid gap-x-8 gap-y-5 md:grid-cols-[minmax(0,1fr)_auto]">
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
        <div className={settings.mode === "exact" ? "opacity-50" : undefined}>
          <label htmlFor="distance" className="mb-2 flex justify-between gap-4 text-sm font-medium">
            <span>Distance</span>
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
            disabled={settings.mode === "exact"}
            onChange={(e) => set("distance", Number(e.target.value))}
            aria-describedby="distance-help"
            className="h-11 w-44 cursor-pointer accent-[var(--accent)] disabled:cursor-not-allowed"
          />
          <p id="distance-help" className="flex justify-between text-xs text-muted">
            <span>closer</span>
            <span>smaller</span>
          </p>
        </div>

        <div>
          <label htmlFor="effort" className="mb-2 block text-sm font-medium">
            Effort
          </label>
          <select
            id="effort"
            value={settings.effort}
            onChange={(e) => set("effort", Number(e.target.value))}
            className="h-11 rounded-md border border-border bg-surface px-3 text-sm"
          >
            {EFFORTS.map((e) => (
              <option key={e.value} value={e.value}>
                {e.label}
              </option>
            ))}
          </select>
        </div>

        <div>
          <label htmlFor="min-gain" className="mb-2 block text-sm font-medium">
            Keep if it saves
          </label>
          <select
            id="min-gain"
            value={settings.minGain}
            onChange={(e) => set("minGain", Number(e.target.value))}
            className="h-11 rounded-md border border-border bg-surface px-3 text-sm"
          >
            {GAINS.map((g) => (
              <option key={g} value={g}>
                {g === 0 ? "anything" : `≥ ${g * 100}%`}
              </option>
            ))}
          </select>
        </div>
      </div>
    </section>
  );
}

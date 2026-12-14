// Pure helpers shared by the UI and tests (Node runs this file directly).

/** Decimal units, like the CLI: 1 kB = 1000 B. */
export function formatBytes(n: number): string {
  if (!Number.isFinite(n) || n < 0) return "–";
  const units = ["B", "kB", "MB", "GB", "TB"];
  let v = n;
  let i = 0;
  while (v >= 1000 && i < units.length - 1) {
    v /= 1000;
    i++;
  }
  if (i === 0) return `${n} B`;
  return `${v >= 100 ? v.toFixed(0) : v.toFixed(1)} ${units[i]}`;
}

/** Fraction saved, e.g. 0.563 → "56%"; never shows "100%" for a non-empty output. */
export function formatSaved(input: number, output: number): string {
  if (input <= 0) return "0%";
  const pct = ((input - output) / input) * 100;
  if (pct > 99 && output > 0) return ">99%";
  return `${Math.round(pct)}%`;
}

export function formatSeconds(ms: number): string {
  return ms < 1000 ? `${Math.max(1, Math.round(ms))} ms` : `${(ms / 1000).toFixed(1)} s`;
}

/** `photo.JPG` → `photo.jxl`; keeps folders; avoids names already taken. */
export function outputName(input: string, ext: string, taken: Set<string> = new Set()): string {
  const slash = input.lastIndexOf("/");
  const dir = input.slice(0, slash + 1);
  const base = input.slice(slash + 1);
  const dot = base.lastIndexOf(".");
  const stem = dot > 0 ? base.slice(0, dot) : base;
  let name = `${dir}${stem}.${ext}`;
  for (let n = 1; taken.has(name); n++) name = `${dir}${stem}-${n}.${ext}`;
  return name;
}

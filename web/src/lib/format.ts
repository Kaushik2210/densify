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

/** A size range, e.g. "1.2 – 1.6 MB"; a single size when the ends meet. */
export function formatRange(low: number, high: number): string {
  if (Math.round(low) === Math.round(high)) return formatBytes(Math.round(low));
  const [a, b] = [formatBytes(Math.round(low)), formatBytes(Math.round(high))];
  const unit = (s: string) => s.split(" ")[1];
  return unit(a) === unit(b) ? `${a.split(" ")[0]} – ${b}` : `${a} – ${b}`;
}

/** The saving a range of output sizes means, e.g. "20–45%". */
export function formatSavedRange(input: number, low: number, high: number): string {
  const most = formatSaved(input, low);
  const least = formatSaved(input, high);
  return most === least ? most : `${least.replace("%", "")}–${most}`;
}

/** Time to go, e.g. "about 9 min left". */
export function formatLeft(ms: number): string {
  if (ms < 60_000) return "less than a minute left";
  const minutes = Math.round(ms / 60_000);
  if (minutes < 60) return `about ${minutes} min left`;
  const [h, m] = [Math.floor(minutes / 60), minutes % 60];
  return `about ${h} h${m ? ` ${m} min` : ""} left`;
}

/** Seconds as m:ss or h:mm:ss, e.g. 75 → "1:15". */
export function formatClock(seconds: number): string {
  const s = Math.max(0, Math.round(seconds));
  const [h, m, r] = [Math.floor(s / 3600), Math.floor((s % 3600) / 60), s % 60];
  const pad = (n: number) => String(n).padStart(2, "0");
  return h > 0 ? `${h}:${pad(m)}:${pad(r)}` : `${m}:${pad(r)}`;
}

/** The last part of a path. */
export function baseName(path: string): string {
  return path.slice(path.lastIndexOf("/") + 1);
}

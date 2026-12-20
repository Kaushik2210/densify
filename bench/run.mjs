// Runs the densify CLI over the corpus (see corpus.mjs) in both modes and
// writes the results:
//
//   bench/results.md                   a markdown table per category
//   README.md                          the same tables, between the bench markers
//   web/src/content/benchmarks.json    the About page's table
//
// Usage: node bench/run.mjs [--densify PATH] [--corpus DIR] [--no-write]
// Without --densify it builds the release CLI with cargo first. Sizes and
// quality come from `densify report --json`; time is wall-clock for the whole
// `densify compress`, verification included.
import { execFileSync } from "node:child_process";
import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { parseArgs } from "node:util";

const root = path.resolve(import.meta.dirname, "..");
const { values } = parseArgs({
  options: {
    densify: { type: "string" },
    corpus: { type: "string", default: path.join(import.meta.dirname, "corpus") },
    "no-write": { type: "boolean", default: false },
  },
});
const corpus = path.resolve(values.corpus);

const SETS = [
  { category: "Photos", set: "Kodak, JPEG", dir: "kodak-jpeg" },
  { category: "Photos", set: "Kodak, PNG", dir: "kodak-png" },
  { category: "Video", set: "Synthetic 720p H.264", dir: "video" },
];
const MODES = ["exact", "visual"];

function densifyBinary() {
  if (values.densify) return path.resolve(values.densify);
  execFileSync("cargo", ["build", "--release", "--quiet", "-p", "densify-cli"], { cwd: root, stdio: "inherit" });
  const meta = JSON.parse(execFileSync("cargo", ["metadata", "--format-version", "1", "--no-deps"], { cwd: root }));
  return path.join(meta.target_directory, "release", process.platform === "win32" ? "densify.exe" : "densify");
}

/** One line on how the outputs were checked, e.g. "bit-exact" or "SSIMULACRA2 ≥ 84.1 (mean 87.0)". */
function quality(entries) {
  const done = entries.filter((e) => e.status.state === "done").map((e) => e.status.verification);
  const by = (kind) => done.filter((v) => v.kind === kind);
  const range = (name, scores) => {
    const min = Math.min(...scores);
    const mean = scores.reduce((a, b) => a + b, 0) / scores.length;
    return `${name} ≥ ${min.toFixed(1)} (mean ${mean.toFixed(1)})`;
  };
  const parts = [];
  if (by("bit_exact").length) parts.push(`bit-exact${by("bit_exact").length < done.length ? ` ×${by("bit_exact").length}` : ""}`);
  if (by("pixel_exact").length) parts.push("pixel-exact");
  if (by("remux").length) parts.push("streams copied");
  if (by("ssimulacra2").length) parts.push(range("SSIMULACRA2", by("ssimulacra2").map((v) => v.score)));
  if (by("vmaf").length) parts.push(range("VMAF", by("vmaf").map((v) => v.score)));
  const kept = entries.length - done.length;
  if (kept) parts.push(`${kept} of ${entries.length} left unchanged`);
  return parts.join("; ");
}

function measure(densify, s, mode) {
  const out = mkdtempSync(path.join(os.tmpdir(), "densify-bench-"));
  try {
    const t0 = performance.now();
    // The CLI's own progress goes nowhere; on failure execFileSync's error carries it.
    execFileSync(densify, ["compress", path.join(corpus, s.dir), "--mode", mode, "--out", out], {
      stdio: ["ignore", "ignore", "pipe"],
    });
    const seconds = (performance.now() - t0) / 1000;
    const report = JSON.parse(execFileSync(densify, ["report", out, "--json"]).toString());
    const entries = report.entries;
    const before = entries.reduce((n, e) => n + e.input_size, 0);
    const after = entries.reduce((n, e) => n + (e.status.state === "done" ? e.status.output_size : e.input_size), 0);
    return { category: s.category, set: s.set, files: entries.length, mode, before, after, quality: quality(entries), seconds };
  } finally {
    rmSync(out, { recursive: true, force: true });
  }
}

const mb = (n) => `${(n / 1e6).toFixed(1)} MB`;
const saved = (r) => `${((1 - r.after / r.before) * 100).toFixed(1)}%`;

function markdown(rows, about) {
  const lines = [about, ""];
  for (const category of [...new Set(rows.map((r) => r.category))]) {
    lines.push(`**${category}**`, "", "| Set | Files | Mode | Before | After | Saved | Quality | Time |", "|---|--:|---|--:|--:|--:|---|--:|");
    for (const r of rows.filter((r) => r.category === category)) {
      lines.push(
        `| ${r.set} | ${r.files} | ${r.mode} | ${mb(r.before)} | ${mb(r.after)} | ${saved(r)} | ${r.quality} | ${r.seconds.toFixed(1)} s |`,
      );
    }
    lines.push("");
  }
  return lines.join("\n").trimEnd() + "\n";
}

const densify = densifyBinary();
for (const s of SETS) {
  if (readdirSync(path.join(corpus, s.dir)).length === 0) throw new Error(`${s.dir} is empty: run bench/corpus.mjs`);
}
const rows = [];
for (const s of SETS) {
  for (const mode of MODES) {
    process.stderr.write(`${s.set}, ${mode}… `);
    rows.push(measure(densify, s, mode));
    process.stderr.write(`${rows.at(-1).seconds.toFixed(1)} s\n`);
  }
}

const version = execFileSync(densify, ["--version"]).toString().trim();
const ffmpeg = execFileSync(process.env.FFMPEG ?? "ffmpeg", ["-hide_banner", "-version"]).toString().split("\n")[0];
const cpus = os.cpus();
const machine = `${cpus[0].model.trim()} (${cpus.length} threads), ${os.type()} ${os.arch()}`;
const measured = new Date().toISOString().slice(0, 10);
const corpusText = "the Kodak suite (24 photos, as PNG and as JPEG) and three synthetic 10-second 720p clips";
const about =
  `Measured ${measured} with ${version} and ${ffmpeg.replace(/ Copyright.*/, "")} on ${machine}; ` +
  "default settings (visual: distance 1.0, VMAF 95, which a chunk may miss by up to 0.5). " +
  "A file whose output is not smaller is left unchanged and counted at its original size. " +
  `Corpus: ${corpusText}, made by \`node bench/corpus.mjs\`. ` +
  "The clips are generated, so their savings say little about real footage.";
const md = markdown(rows, about);
process.stdout.write(`\n${md}`);

if (!values["no-write"]) {
  writeFileSync(path.join(import.meta.dirname, "results.md"), `# Benchmarks\n\n${md}`);
  const readme = path.join(root, "README.md");
  const text = readFileSync(readme, "utf8");
  const start = "<!-- bench:start -->";
  const end = "<!-- bench:end -->";
  if (!text.includes(start) || !text.includes(end)) throw new Error("README.md has no bench markers");
  writeFileSync(readme, text.replace(new RegExp(`${start}[\\s\\S]*${end}`), `${start}\n${md}${end}`));
  const json = {
    measured,
    machine,
    corpus: corpusText,
    rows: rows.map(({ set, files, mode, before, after, quality, seconds }) => ({
      set,
      files,
      mode,
      before,
      after,
      quality,
      seconds: Math.round(seconds * 10) / 10,
    })),
  };
  writeFileSync(path.join(root, "web", "src", "content", "benchmarks.json"), `${JSON.stringify(json, null, 2)}\n`);
}

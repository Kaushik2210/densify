// Prepares the benchmark corpus in bench/corpus (git-ignored):
//
//   kodak-png/   the Kodak suite: 24 lossless 768x512 photos, about 15 MB,
//                downloaded once from r0k.us and checked against SHA-256 sums
//   kodak-jpeg/  the same photos as JPEG, made with ffmpeg (quality about 90,
//                4:2:0, like a camera)
//   video/       synthetic clips made with ffmpeg and libx264 at phone-like
//                bitrates; they show the pipeline, not what real footage saves
//
// Usage: node bench/corpus.mjs [--corpus DIR]   (needs ffmpeg with libx264)
import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";

const { values } = parseArgs({
  options: { corpus: { type: "string", default: path.join(import.meta.dirname, "corpus") } },
});
const corpus = path.resolve(values.corpus);
const ffmpeg = process.env.FFMPEG ?? "ffmpeg";
const run = (...args) => execFileSync(ffmpeg, ["-hide_banner", "-loglevel", "error", "-y", ...args]);

const KODAK = "https://r0k.us/graphics/kodak/kodak";
// As first downloaded; the files are served over HTTPS but not signed.
const KODAK_SHA256 = {
  "kodim01.png": "a56e27cbf5f843c048b6af1d6e090760e9c92fadba88b7dee0205918a37523bd",
  "kodim02.png": "4f4b74a79237e311d72cad958237b5f7088d8bce1c82305ebefe1a70e3022dfd",
  "kodim03.png": "e25ca1ff2f0c0cb5fdfd5f9b0a0bb21ac4c3de3c84a67f35b09a85d3306249db",
  "kodim04.png": "e3b946107c5d3441c022f678d0c3caf1e224d81b1604ba840a4f88e562de61aa",
  "kodim05.png": "10349e963c5c813d327852f82c1795fa4148d69fedffc4c589bee458e3ac3d53",
  "kodim06.png": "363510303b715d4cbc384e1ce227e466b613a09e1b71ae985882bf8e7fbd9b18",
  "kodim07.png": "b77d3f006f42414bb242222e0482e750c0fb9e5ee8d4bed2f6f11c5605fe54a4",
  "kodim08.png": "ba23983c76b4832ee0e8af0592664756841a16779acd69f792e268fb6d13d6e7",
  "kodim09.png": "6a4361c2fc194feb4edaa9f9a4a0620fb9943e460ac7fdf037fb0f6dd6607a7d",
  "kodim10.png": "9dfb70f5867c29ff9ed6313683f19b3d867849e40fbc0c4c54a4a89df341cf23",
  "kodim11.png": "7936814b58b5387fce2e4e2488b4ec830dadd95fa9520f358ddb30990b50f2b6",
  "kodim12.png": "d78c37c2f04f23761ed2367dd77e2db584ddd4c3950833fecf89f199a8126980",
  "kodim13.png": "bc34a3ce58dea09dce1704c997171602de90cb34d0c8503a988b77f473d39b08",
  "kodim14.png": "55a94550ff18f3246c4074fd32b77b0c74447c26b6ad274d564d999c0450ba6e",
  "kodim15.png": "7538cbb80cb9103606c48b806eae57d56c885c7f90b9b3be70a41160f9cbb683",
  "kodim16.png": "a89c7268ccd4718ba424a99fc4643c572cf692ca6eae887185ceb4e9f11d2e54",
  "kodim17.png": "37afcc89fbdcb76d9518e04b2fc011027e2f4cd14b3b2f83cefd721641a47c5b",
  "kodim18.png": "1a9258c365988961d87a0598725b609139c303ad48a5aad6c503c3b1a87849aa",
  "kodim19.png": "b7450b264b1b0a411390d8931b112c27905a992520fc90569dc4b920aa32bbdc",
  "kodim20.png": "3b46c71e3b92a563820ba32936be8330c586c41f938efd94be938386aae4328a",
  "kodim21.png": "ac958597c82073f6bb65129c68f72b651db5b9efd82e11547d07350214bc268b",
  "kodim22.png": "1cee58eb1f2d9c7ebb254d208a03c783ce6cf2c4d8c2cf45e235dd23b4ce1b29",
  "kodim23.png": "e3111a2fd4da24af15d6459ef9eacfe54106b38e27b4a21821b75c3f5d2d5baf",
  "kodim24.png": "1071c68372cc5a01435c2c225a5cf7d4bb803846ec08bb6b3d6721b156d7cb96",
};

async function kodak() {
  const dir = path.join(corpus, "kodak-png");
  mkdirSync(dir, { recursive: true });
  for (let i = 1; i <= 24; i++) {
    const name = `kodim${String(i).padStart(2, "0")}.png`;
    const file = path.join(dir, name);
    if (!existsSync(file)) {
      const res = await fetch(`${KODAK}/${name}`);
      if (!res.ok) throw new Error(`${name}: HTTP ${res.status}`);
      writeFileSync(file, Buffer.from(await res.arrayBuffer()));
      console.log(`downloaded ${name}`);
    }
    const bytes = readFileSync(file);
    if (!bytes.subarray(0, 8).equals(Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]))) {
      throw new Error(`${name} is not a PNG`);
    }
    const sum = createHash("sha256").update(bytes).digest("hex");
    if (KODAK_SHA256[name] !== sum) throw new Error(`${name}: unexpected SHA-256 ${sum}`);
  }
  return dir;
}

function jpegs(pngs) {
  const dir = path.join(corpus, "kodak-jpeg");
  mkdirSync(dir, { recursive: true });
  for (let i = 1; i <= 24; i++) {
    const n = `kodim${String(i).padStart(2, "0")}`;
    const out = path.join(dir, `${n}.jpg`);
    if (!existsSync(out)) run("-i", path.join(pngs, `${n}.png`), "-q:v", "3", "-pix_fmt", "yuvj420p", out);
  }
}

function videos() {
  const dir = path.join(corpus, "video");
  mkdirSync(dir, { recursive: true });
  const clips = {
    // Fine detail in constant motion: hard for any encoder.
    "fractal-zoom.mp4": ["mandelbrot=size=1280x720:rate=30"],
    // Smooth gradients under film-like grain, which costs an encoder a lot of bits.
    "grain.mp4": ["gradients=size=1280x720:rate=30:speed=0.02", "noise=alls=10:allf=t"],
    // A test card with moving parts and flat areas.
    "test-card.mp4": ["testsrc2=size=1280x720:rate=30"],
  };
  for (const [name, [source, filter]] of Object.entries(clips)) {
    const out = path.join(dir, name);
    if (existsSync(out)) continue;
    run(
      ...["-f", "lavfi", "-i", source],
      ...["-f", "lavfi", "-i", "sine=frequency=330:sample_rate=48000"],
      ...(filter ? ["-vf", filter] : []),
      ...["-t", "10", "-map", "0:v", "-map", "1:a", "-pix_fmt", "yuv420p"],
      ...["-c:v", "libx264", "-preset", "fast", "-b:v", "12M", "-maxrate", "16M", "-bufsize", "16M"],
      ...["-c:a", "aac", "-b:a", "128k", "-movflags", "+faststart", out],
    );
    console.log(`made ${name}`);
  }
}

const pngs = await kodak();
jpegs(pngs);
videos();
console.log(`corpus ready in ${corpus}`);

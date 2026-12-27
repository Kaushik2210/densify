# densify

Shrink photos and videos — including multi-hour videos and phone camera media — to the
smallest size that keeps their content, and prove it: every output is decoded and checked
before you get it, and anything that isn't smaller stays as it was.

[![CI](https://github.com/Kaushik2210/densify/actions/workflows/ci.yml/badge.svg)](https://github.com/Kaushik2210/densify/actions/workflows/ci.yml)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/results-dark.png">
  <img src="docs/results-light.png" alt="Results for five photos: 2.2 MB became 310 kB, each with its size before and after, its quality check, and the note that it was never uploaded">
</picture>

- **Photos** (JPEG, PNG, TIFF, BMP, WebP) become JPEG XL **in your browser**, in Web Workers
  running the Rust code compiled to wasm. They are never uploaded.
- **Videos** become AV1 (SVT-AV1, 10-bit) at a measured VMAF target,
  encoded scene by scene in parallel and resumable after a restart. Exact mode only remuxes.
- **Phone media**: HEIC, iPhone Live Photos (the link between still and video is kept and
  checked), Android Motion Photos (rebuilt as one valid file, or split), Dolby Vision (left
  alone unless you opt in).
- Two modes: **exact** (bit-exact recovery: a JPEG comes back byte for byte from its JPEG XL)
  and **visual** (visually lossless, with the SSIMULACRA2 or VMAF score recorded).
- A web app, an HTTP server for the heavy work, and a CLI for whole libraries, all on the
  same Rust core.

![Comparing a photo of five colourful caps: the original on the left of a slider, the 88% smaller result on the right](docs/compare.jpg)

**Try it:** https://kaushik2210.github.io/densify/ compresses photos in your browser. Video and
phone media need the full app below.

## Run it

```sh
docker compose up
```

Then open http://localhost:8080. The image holds the server, the web app and an ffmpeg with
SVT-AV1 and libvmaf; job data lives in the `densify-data` volume. For a whole library on disk,
use the CLI instead: [download it](https://github.com/Kaushik2210/densify/releases/latest) or
[build it](#build-and-test).

## Architecture

```mermaid
flowchart LR
  subgraph browser["Browser"]
    app["Next.js app<br/>(static export)"]
    workers["Web Workers<br/>densify-wasm"]
    app -- "photos" --> workers
  end
  subgraph server["densify-server (Axum)"]
    api["HTTP API<br/>tus uploads, jobs, SSE, ZIP"]
    queue[("SQLite<br/>job queue")]
    pool["worker pool"]
    api --> queue --> pool
  end
  cli["densify CLI"]
  app -- "videos and phone media<br/>(tus, resumable)" --> api
  api -- "progress (SSE),<br/>results" --> app
  subgraph crates["Rust crates"]
    image["image<br/>JPEG XL, SSIMULACRA2<br/>(also wasm32)"]
    video["video<br/>scene chunks,<br/>VMAF-targeted CRF"]
    phone["phone<br/>HEIC, Live Photos,<br/>Motion Photos"]
    core["core<br/>manifest, verification,<br/>safety rules"]
  end
  workers --> image
  pool --> video
  pool --> phone
  cli --> image
  cli --> video
  cli --> phone
  image --> core
  video --> core
  phone --> core
  video --> ffmpeg[["ffmpeg<br/>SVT-AV1, libvmaf"]]
  phone --> ffmpeg
```

| Crate / folder | |
|---|---|
| `crates/core` | job manifest, verification records, the rules every output must pass |
| `crates/image` | JPEG XL encode/decode, SSIMULACRA2; compiles to `wasm32-unknown-unknown` |
| `crates/video` | ffmpeg pipeline: probing, scene chunks, CRF search on sampled frames, concat, mux |
| `crates/phone` | HEIF parsing, Live Photo pairing and linking, Motion Photo split/rebuild |
| `crates/wasm` | wasm-bindgen wrapper around `crates/image` for the browser |
| `crates/server` | Axum API, tus uploads, SQLite job queue, SSE, sweeper; serves the web app |
| `crates/cli` | `densify compress \| restore \| analyze \| resume \| report` |
| `web/` | Next.js (App Router, TypeScript, Tailwind), exported as static files |
| `bench/` | benchmark corpus and runner |

## Privacy model

- **Photos never leave the device.** They are compressed in the page; the server refuses
  plain photos even if something sent one. The page's Content-Security-Policy only lets it
  talk to its own origin and the densify server it was built for, so this is checkable in the
  browser's devtools, and the end-to-end tests assert that compressing photos sends nothing.
- **Video and phone media go to the server you point the app at** — yours when self-hosted.
  There they are stored under random UUIDv4 names, which are the only way to reach a job;
  inputs are deleted when the job finishes and results 15 minutes after their download, or
  after 24 hours at the latest. Logs never contain file names or metadata.
- No accounts, no analytics, no third-party requests: fonts, scripts and the codec are all
  served by densify itself.
- **Strip GPS location** removes locations from outputs (EXIF, XMP and video location tags);
  originals are never touched.

## Guarantees (enforced in `densify-core`)

- Inputs are never modified or deleted. Outputs are written under a temporary name inside the
  output folder and renamed only after they pass verification; paths are checked so nothing
  is ever written outside that folder or over an input.
- Files are identified by magic bytes, never by extension.
- An output is kept only if it is smaller (and meets `--min-gain`); otherwise the original stands.
- Every output records a verification: BLAKE3 or pixel match, stream hashes (exact), or
  SSIMULACRA2 / VMAF (visual).
- Outputs keep the original's modification time and metadata.
- The job manifest is saved atomically as work progresses, so `densify resume` picks up where
  a job stopped.

## Benchmarks

Made by `node bench/corpus.mjs && node bench/run.mjs`, which also writes
[bench/results.md](bench/results.md) and the About page's table. Visual mode keeps the
smallest candidate that passes its check, so a visual row can show bit-exact results when
lossless recompression beat every lossy encode.

<!-- bench:start -->
Measured 2026-12-16 with densify 0.1.0 and ffmpeg version 9.0.1-full_build-www.gyan.dev
 on 13th Gen Intel(R) Core(TM) i7-1360P (16 threads), Windows_NT x64; default settings (visual: distance 1.0, VMAF 95, which a chunk may miss by up to 0.5). A file whose output is not smaller is left unchanged and counted at its original size. Corpus: the Kodak suite (24 photos, as PNG and as JPEG) and three synthetic 10-second 720p clips, made by `node bench/corpus.mjs`. The clips are generated, so their savings say little about real footage.

**Photos**

| Set | Files | Mode | Before | After | Saved | Quality | Time |
|---|--:|---|--:|--:|--:|---|--:|
| Kodak, JPEG | 24 | exact | 2.0 MB | 1.8 MB | 10.4% | bit-exact | 1.4 s |
| Kodak, JPEG | 24 | visual | 2.0 MB | 1.8 MB | 10.4% | bit-exact | 7.8 s |
| Kodak, PNG | 24 | exact | 15.4 MB | 10.5 MB | 31.8% | pixel-exact | 54.9 s |
| Kodak, PNG | 24 | visual | 15.4 MB | 2.2 MB | 85.5% | SSIMULACRA2 ≥ 83.9 (mean 85.7) | 44.0 s |

**Video**

| Set | Files | Mode | Before | After | Saved | Quality | Time |
|---|--:|---|--:|--:|--:|---|--:|
| Synthetic 720p H.264 | 3 | exact | 44.4 MB | 44.4 MB | 0.0% | 3 of 3 left unchanged | 7.1 s |
| Synthetic 720p H.264 | 3 | visual | 44.4 MB | 30.8 MB | 30.5% | VMAF ≥ 94.8 (mean 94.8); 1 of 3 left unchanged | 188.6 s |
<!-- bench:end -->

## Images

| Mode | Input | Output | Check before the output is kept |
|---|---|---|---|
| exact | JPEG | JXL, lossless JPEG recompression | rebuilt JPEG is byte-identical; its BLAKE3 is stored in the file |
| exact | PNG, TIFF, BMP, lossless WebP | JXL lossless | decoded pixels identical (8/16-bit, gray/RGB, alpha) |
| visual | JPEG, PNG, TIFF, BMP, WebP | smallest of lossy JXL (distance 1.0) and the exact candidates | SSIMULACRA2 score recorded |

`densify restore` (or dropping the `.jxl` on the web app) gives back the original JPEG.

Outputs are decoded by two independent decoders, zenjxl-decoder and jxl-oxide, and accepted
if either reproduces the original exactly. Each has bugs on some valid files (confirmed
against libjxl); every case is a regression test. zenjxl is used single-threaded and through
a small wasm patch in `vendor/` (see `vendor/README.md`).

Left untouched for now, with a reason in the report: JPEGs with a non-default EXIF
orientation in exact mode (the encoder can't write JXL orientation yet), and lossy encoding
of non-sRGB images such as Display P3 (no colour management yet; they get the lossless
candidate only).

## Video

| Mode | What happens | Check before the output is kept |
|---|---|---|
| visual (default) | main video re-encoded to 10-bit AV1 with SVT-AV1, scene by scene, each at the highest CRF whose VMAF meets `--vmaf` (default 95); audio, subtitles, chapters and other streams copied untouched | every chunk's VMAF at least the target minus 0.5; every frame at its original time; copied streams hash identically |
| exact | remux only: every stream copied into a fresh container | every stream's packets hash identically (SHA-256) |

In both modes the output must also keep the frame size, rotation, colour description, HDR10
mastering and light-level metadata, file metadata (creation time, location, camera keys) and
duration, or it is rejected. MP4 and MOV become MP4 (ffmpeg can't put AV1 in MOV); Matroska
stays Matroska.

How a visual encode runs:

1. **Scene chunks.** ffmpeg's `scdet` finds scene changes on a 320-pixel-wide copy, and the
   video is cut there into chunks of 15–90 seconds (long scenes are split evenly).
2. **A CRF per chunk.** Each chunk gets its own CRF: the highest whose VMAF meets the target
   on one to three three-second samples of it (chunks up to 8 s are measured whole). The
   search starts from the CRF the other chunks settled on, so most chunks take two or three
   trial encodes. If the samples show the result can't meet `--min-gain`, densify stops
   before the long encode.
3. **Parallel encodes.** Several chunks encode at once (`--jobs`; by default one per 8 cores,
   or per 16 above 1440p, at most 4). Each finished chunk must have exactly its frames and a
   VMAF of at least the target minus 0.5, or it is re-encoded up to twice, 3 CRF lower each
   time.
4. **A lossless join.** The chunks are concatenated without re-encoding, every frame at its
   original timestamp, and muxed with the original's other streams; the output's frame
   times must match the input's to within 2 ms. The reported VMAF is the frame-weighted mean
   over the chunks.

Progress is saved after every chunk in the job's work folder, so an interrupted encode (a
crash, Ctrl-C, a server restart) carries on from the chunks already done. Long videos are
never loaded into memory; ffmpeg streams them from disk, and a stalled ffmpeg is stopped
after 10 minutes without progress.

Two choices worth knowing:

- **No film-grain synthesis.** SVT-AV1 can strip grain and have the player add statistically
  similar grain back, which saves a lot on grainy footage. But the synthesized grain isn't
  the original pixels, so VMAF counts it as error and the quality target couldn't be
  verified. Grainy video simply gets a lower CRF.
- **Audio is kept as it is.** Re-encoding to Opus would save little on phone video (the
  video stream is nearly all of the size) and would make the audio unverifiable.

Left untouched, with a reason in the report: Dolby Vision (its dynamic metadata would be
lost), interlaced video, 4:2:2 and 4:4:4 video, more than 10 bits per sample, and video that
is already AV1. Data tracks MP4 can't hold, such as QuickTime timecode, are left out in visual
mode, and the report says so.

Videos are processed one at a time after the images; `--preset` (0–13, default 6) trades
encoding time for size. Expect a multi-hour 4K video to take hours at the default; it
resumes where it stopped if interrupted.

Needs `ffmpeg` and `ffprobe` on `PATH`, built with libsvtav1, libvmaf and the streamhash
muxer (on Windows, the gyan.dev "full" build has all three; densify names anything missing).
Without them, videos stay pending and `densify resume` picks them up once ffmpeg is installed.

Known limitations:

- In the browser, visual mode handles photos up to about 30 megapixels and exact mode about 45:
  a page's wasm can address 4 GB. A 24-megapixel JPEG needs about 1.3 GB in visual mode, and as
  many photos run at once as fit in a quarter of the computer's memory. Browsers slow down
  hidden tabs, so keep the page in view during a long run. The CLI has no such
  limit. The browser build uses WebAssembly SIMD (Safari 16.4 or later).
- VMAF was designed for SDR video; for HDR its score is only a rough guide.
- Audio is copied as it is, even uncompressed PCM.

## Phone media

Folders straight off a phone, in the CLI (`densify ./DCIM`) and on the server.

| File | What densify does | Kept as it is when |
|---|---|---|
| HEIC (visual mode) | decodes it and writes JXL, with EXIF, orientation, date and location (unless `--strip-gps`) | under 10% smaller (`--min-gain`), or it holds an HDR gain map, depth or other auxiliary image, HDR (PQ/HLG) or a codec other than HEVC: a JXL couldn't carry them, and the report says which |
| HEIC (exact mode) | nothing: no bit-exact recompression exists, so it's reported as already efficient | always |
| Live Photo (a still and its `.MOV`) | still → JXL (HEIC/JPEG as above), video → AV1 MP4 with Apple's content identifier, the still-image-time track and its other metadata copied over | either half can't be done or the identifiers in the outputs don't match: then **both** stay original ("Live Photo link would break") |
| Motion Photo (Google `MVIMG`/`PXL_*.MP.jpg`, Samsung) | keeps the photo, re-encodes the video inside to AV1 and rebuilds the file with corrected XMP offsets (and Samsung's trailer) | the rebuilt file doesn't parse back to the same photo and a playable video |
| Phone video | AV1 at a VMAF target, keeping rotation, creation date, location and HDR10/HLG | as for any video |
| Dolby Vision video | nothing by default: re-encoding drops its dynamic metadata | always, unless `--dolby-vision base-layer` re-encodes a profile 8 file's HDR10/HLG/SDR base layer |

Live Photos are paired by Apple's content identifier (the still's MakerNote and the video's
QuickTime metadata), falling back to the same name in the same folder. A pair is one unit: it
is processed together, both results are written together, and the link is checked in the
outputs. `--live-photo keep` leaves pairs untouched, `--live-photo still-only` compresses the
still and leaves the video out of the output.

`--motion-photo split` writes the photo (JXL) and its video (MP4) as two files instead, and
`--motion-photo keep` leaves Motion Photos untouched. HEIC Motion Photos are left untouched for
now, with a reason.

`--strip-gps` removes locations from EXIF, XMP (including MPF images), QuickTime/MP4 location
tags and Apple's location key, and leaves out GoPro/camera telemetry tracks that carry GPS;
the output is checked for any location left. When locations are kept, video outputs also get
the `©xyz` atom Android galleries read (ffmpeg writes only a `loci` box).

Why HEIC is decoded natively (CLI and server) and not in the browser: browsers other than
Safari don't decode HEVC for web pages, so the page would need its own HEVC decoder in wasm
(libheif-js and libde265 add megabytes, decode 12-megapixel tile grids slowly, and shipping an
HEVC decoder to every visitor raises patent-licensing questions). densify parses the HEIF
container in Rust (tile grids, rotation and mirroring, EXIF/XMP, colour information, gain maps
and auxiliary images, all checked) and decodes the HEVC tiles with the ffmpeg it already needs
for video. libheif-rs needs the C library at build time, so it isn't used; nothing in densify
depends on it.

## Server

`densify-server` takes videos and phone media over HTTP for the web app: resumable uploads
(the [tus](https://tus.io) 1.0.0 protocol, for tus-js-client), a job queue that survives
restarts, and progress as server-sent events. Plain photos never reach it; the web app does
them in the browser, and the server refuses them.

| Endpoint | |
|---|---|
| `GET /api/info` | version, available modes and this server's limits |
| `POST /api/uploads`, `HEAD`/`PATCH`/`DELETE /api/uploads/{id}` | tus, with the creation, termination and expiration extensions |
| `POST /api/jobs` `{"upload_id", "mode": "visual" \| "exact", "vmaf": 90–98, "min_gain": 0–0.9}` | queue a finished upload |
| `GET /api/jobs/{id}` | status, stage, progress, `kind`, result and its `outputs` |
| `GET /api/jobs/{id}/events` | the same as `status` events, until the job finishes |
| `GET /api/jobs/{id}/download`, `.../download/{n}` | the result; `n` ≥ 1 for a Live Photo's video or a split Motion Photo's video |
| `GET /api/jobs/{id}/frames/{n}/before\|after` | PNG frames for the comparison slider, listed in the job's `frames` once it is done |
| `POST /api/zip` (form: `jobs=id,id,…`) | every result of up to 2000 finished jobs as one streamed ZIP |
| `DELETE /api/jobs/{id}` | cancel and delete |

The kind of job follows from what was uploaded: a video, a HEIC photo, a Motion Photo, or a
Live Photo, which is two uploads in one job (`"video_upload_id"` for the `.MOV`; their
identifiers must match). Optional fields: `"distance"` (0.5–3.0) for photos, `"strip_gps"`,
`"live_photo": "compress" | "still-only"`, `"motion_photo": "rebuild" | "split"` and
`"dolby_vision": "skip" | "base-layer"`, as in the CLI.

When a job finishes the server also renders before/after frames for the results page: at a
quarter, half and three quarters of a video, or a HEIC photo and its JPEG XL, as PNG scaled to
fit 1920×1080, since browsers can't show HEIC or always decode AV1. None for HDR video, which
an 8-bit PNG would show washed out.

A job that was running when the server stopped (shutdown or crash) is queued again on the
next start and carries on from its finished chunks; its status then reports `resumed`.

Privacy and safety:

- Uploads, inputs and results are stored under random UUIDv4 names, which are also the only
  way to reach a job. The original file name is kept only to name the download.
- The input is deleted when its job finishes, the result 15 minutes after it has been
  downloaded in full (on its own or in a ZIP), and everything 24 hours after the job finished at the latest. A sweeper
  runs every minute and also deletes any file the database doesn't know.
- Logs name routes (`/api/jobs/{id}`), never URLs, and identify jobs by an 8-character prefix
  of their ID; no file names or metadata are logged.
- Uploads are checked by their first bytes as soon as those arrive: anything that isn't MP4,
  MOV, Matroska/WebM, AVI, JPEG or HEIC is refused and deleted. A finished upload is classified
  (and videos probed) before it is queued, so plain photos, unreadable or over-long videos and
  mismatched Live Photo halves are refused at once.
- ffmpeg runs with timeouts: probes are bounded, a stalled encode is stopped, and a job has a
  maximum running time. HEIC decoding is capped at 268 megapixels and 4096 tiles, with a
  timeout and a cap on decoded bytes, and photos at 256 MB.
- Requests are rate-limited per client address, JSON bodies are capped at 64 KB, uploads at
  `MAX_UPLOAD_GB`, and CORS only admits `ALLOWED_ORIGIN`.

Configuration (environment variables):

| Variable | Default | |
|---|---|---|
| `BIND` | `0.0.0.0:8080` | |
| `DATA_DIR` | `./data` | database, uploads, job files |
| `ALLOWED_ORIGIN` | `http://localhost:3000` | comma-separated origins of the web app |
| `SELF_HOSTED` | `false` | `true` removes the limits below unless they're set |
| `MAX_UPLOAD_GB` | 2 | 0 or `unlimited` for none |
| `MAX_VIDEO_MINUTES` | 30 | |
| `MAX_STORAGE_GB` | 20 | uploads and results together |
| `JOB_TIMEOUT_MINUTES` | 360 | |
| `RETENTION_HOURS` | 24 | at most 24 unless self-hosted |
| `WORKERS` | 1 | jobs at once (each already uses every core) |
| `CHUNK_WORKERS` | 0 (auto) | scene chunks per job at once |
| `PRESET` | 6 | SVT-AV1 preset, 0–13 |
| `RATE_LIMIT_PER_MINUTE` | 600 | API requests per address; 0 turns it off |
| `CREATE_LIMIT_PER_HOUR` | 120 | uploads and jobs started per address |
| `TRUST_PROXY` | `false` | take the client address from `X-Forwarded-For` (only behind a proxy that sets it) |
| `STATIC_DIR` | | also serve the web app's files |
| `RUST_LOG` | `info,sqlx=warn` | log filter |

```sh
SELF_HOSTED=true cargo run --release -p densify-server
```

With `STATIC_DIR` pointing at the web app's static export (`web/out`), the server also serves
the pages, from the same origin as the API, with their security headers
(Content-Security-Policy, `frame-ancestors 'none'`, `no-referrer`, `nosniff`). That is how the
Docker image runs.

## Web app

`web/` is a Next.js app with three pages:

- **Compress** (`/`): drop files or whole folders. Each file is identified by its contents
  (photo, HEIC, Live Photo pair, Motion Photo, video, Dolby Vision) and a *Before you start*
  table estimates the saving per kind of file before anything is changed or uploaded: photos
  by compressing samples of them in the browser, video and HEIC from typical ranges, the same
  estimator as `densify analyze`. Then **Start**: photos are compressed in this tab by the Rust
  code compiled to wasm in Web Workers and never leave the device; everything else is uploaded
  (tus, resumable) to a densify server and followed live over server-sent events. Results show
  each file's size before and after, its quality check (bit-exact, pixel-exact, SSIMULACRA2 or
  VMAF), a before/after comparison slider (frames for video), and downloads one by one or as
  a ZIP: built in the browser for photos, streamed by the server for the rest.
- **Restore** (`/restore`): exact-mode JPEG XL back to the original JPEG, byte for byte.
- **About** (`/about`): what exact and visual mean, why HEIC gains are small, the Live Photo,
  Motion Photo and Dolby Vision caveats, the privacy model, and benchmarks.

`npm run build` writes a static export to `web/out`. Its pages carry their
Content-Security-Policy as a `<meta>` tag, so it holds wherever they are hosted: requests may
only go to the page's own origin and, when the API lives elsewhere, the densify server named
by `NEXT_PUBLIC_DENSIFY_SERVER` at build time (in development the app looks for one at
`http://localhost:8080`). That server's `ALLOWED_ORIGIN` must then name the web app. Without a
server, photos still work and the page says how to start one. `NEXT_PUBLIC_SOURCE_URL` adds a
link to the source code to the footer (see [License](#license)).

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked
cd web
npm install
npm run wasm     # build the codec into src/wasm
npm test         # wasm round trips (same checks as native) + helpers
npm run dev      # with `cargo run -p densify-server` alongside for video
```

An export built on Windows writes Next.js's link-prefetch files into folders instead of flat
files ([vercel/next.js#92339](https://github.com/vercel/next.js/issues/92339)), so its
prefetches return 404 and navigation fetches pages on click instead. Builds on Linux, such as
the Docker image and CI, are not affected.

## Deploying

- **Images work anywhere.** They run in the visitor's browser, so `web/out` can be served by
  any static host or CDN. Build it with `NEXT_PUBLIC_DENSIFY_SERVER=https://api.example.com`
  to send video there, and set that server's `ALLOWED_ORIGIN` to the site's origin. If the
  host can set headers, add `frame-ancestors 'none'` (a `<meta>` policy can't). With no server
  at all, build with `NEXT_PUBLIC_PHOTOS_ONLY=true`, which drops the video settings, and
  `BASE_PATH=/name` if the site lives under a path. CI publishes the GitHub Pages demo this way.
- **Video needs a CPU-heavy machine.** SVT-AV1 and the VMAF measurements behind the CRF
  search use every core for a long time; see the benchmark times above, and expect far more
  for long or 4K footage. Use a compute-optimized instance with many cores and fast local
  disk for `DATA_DIR` (uploads, chunks and results are streamed from disk, so memory needs
  stay modest). Keep `WORKERS=1` unless you have cores to spare; `CHUNK_WORKERS` and `PRESET`
  trade speed for size.
- **One container** does both: `docker build -t densify .`, then
  `docker run -p 8080:8080 -v densify-data:/data densify`. Set `ALLOWED_ORIGIN` to the URL
  people use; leave `SELF_HOSTED` off for a public instance so the upload, length and storage
  limits apply.
- **Behind a reverse proxy**: set `TRUST_PROXY=true` so rate limits see client addresses,
  allow request bodies of at least 64 MiB (the size of each upload chunk), and give
  `/api/jobs/*/events` long read timeouts (the server already asks proxies not to buffer it).
- **Source link**: a public deployment must offer its source (AGPL-3.0). Build with
  `--build-arg NEXT_PUBLIC_SOURCE_URL=https://…` (or `DENSIFY_SOURCE_URL` with compose) and
  the footer links to it.

## Build and test

```sh
cargo test --workspace --features densify-phone/testkit
cargo clippy --workspace --all-targets --features densify-phone/testkit -- -D warnings
cargo run -p densify-cli -- analyze ~/Pictures
cargo run -p densify-cli -- compress ~/Pictures --out ./densify-out --mode exact
```

The video, phone and server tests generate their media with ffmpeg (libx264/libx265 for the
synthetic phone files); without a suitable ffmpeg they pass and say they were skipped.

The web app:

```sh
cd web
npm run typecheck && npm run lint && npm test
npm run wasm && npm run build   # static export in web/out
npx playwright install chromium
npm run e2e
```

The end-to-end tests start `densify-server` on the static export (`cargo run`, or
`DENSIFY_SERVER_BIN`), as the Docker image does, and check that photos are compressed and
downloaded without any upload, that an exact-mode JPEG restores byte for byte, and that a
video is uploaded, compressed on the server and downloaded. Set `PLAYWRIGHT_CHANNEL=msedge`
(or `chrome`) to use an installed browser instead.

CI (`.github/workflows/ci.yml`) runs rustfmt, clippy with `-D warnings` (native and wasm32),
the Rust tests on Linux, Windows and macOS, the wasm and web builds with ESLint and the
TypeScript check, the Playwright tests, and a Docker build with a smoke test of the image.

On Windows, if the checkout lives under a long path, set `CARGO_TARGET_DIR` to a short
directory to avoid the linker's path-length limit (LNK1104).

## License

AGPL-3.0-or-later (required by `jxl-encoder`); see [LICENSE](LICENSE). If you host densify for
others, the AGPL asks you to offer them its source: set `NEXT_PUBLIC_SOURCE_URL` when building
the web app and every page links to it in the footer.

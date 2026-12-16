# densify

Shrink images and videos — including multi-hour videos and phone camera media — to the
smallest size that keeps their content. Rust core, web app + CLI. **Work in progress.**

Status: milestone 7 of 8. Images work in the CLI and in the browser (`web/`). Video and
phone media (HEIC, Live Photos, Motion Photos, Dolby Vision) work in the CLI, and in the web
app through the HTTP server (`densify-server`). Still to come: Docker, CI, end-to-end tests
and benchmarks.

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
  a ZIP: built in the browser with fflate for photos, streamed by the server for the rest.
- **Restore** (`/restore`): exact-mode JPEG XL back to the original JPEG, byte for byte.
- **About** (`/about`): what exact and visual mean, why HEIC gains are small, the Live Photo,
  Motion Photo and Dolby Vision caveats, the privacy model, and benchmarks.

In production the Content-Security-Policy only allows requests to the page's own origin and,
when it lives elsewhere, the densify server named by `NEXT_PUBLIC_DENSIFY_SERVER` (in
development the app looks for one at `http://localhost:8080`). The server's `ALLOWED_ORIGIN`
must name the web app. Without a server, photos still work and the page says how to start one.
Needs the `wasm32-unknown-unknown` target and `wasm-bindgen-cli` at the version in
`Cargo.lock`.

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked
cd web
npm install
npm run wasm     # build the codec into src/wasm
npm test         # wasm round trips (same checks as native) + helpers
npm run dev
```

## Build

```sh
cargo test --workspace
cargo run -p densify-cli -- analyze ~/Pictures
cargo run -p densify-cli -- compress ~/Pictures --out ./densify-out --mode exact
```

The video and server tests generate clips with ffmpeg; without a suitable ffmpeg they pass
and say they were skipped.

On Windows, if the checkout lives under a long path, set `CARGO_TARGET_DIR` to a short
directory to avoid the linker's path-length limit (LNK1104).

## License

AGPL-3.0-or-later (required by `jxl-encoder`).

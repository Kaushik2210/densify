# densify

Shrink images and videos — including multi-hour videos and phone camera media — to the
smallest size that keeps their content. Rust core, web app + CLI. **Work in progress.**

Status: milestone 4 of 8. Images work in the CLI and in the browser (`web/`); video works in
the CLI. Phone media (HEIC, Live Photos, Motion Photos) arrives in milestone 6; until then
those files stay pending in a CLI job, and `densify resume` picks them up later.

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
| visual (default) | main video re-encoded to 10-bit AV1 with SVT-AV1 at the highest CRF whose VMAF meets `--vmaf` (default 95); audio, subtitles, chapters and other streams copied untouched | VMAF of the whole output at least the target minus 0.5; copied streams hash identically |
| exact | remux only: every stream copied into a fresh container | every stream's packets hash identically (SHA-256) |

In both modes the output must also keep the frame size, rotation, colour description, HDR10
mastering and light-level metadata, file metadata (creation time, location, camera keys) and
duration, or it is rejected. MP4 and MOV become MP4 (ffmpeg can't put AV1 in MOV); Matroska
stays Matroska.

The CRF comes from a binary search on 3–8 three-second samples spread through the video
(clips up to 24 s are measured whole). If the samples show the AV1 file can't meet
`--min-gain`, densify stops there instead of spending hours on the full encode. If the whole
file then scores lower than the samples promised, it is re-encoded once at a lower CRF.

Left untouched, with a reason in the report: Dolby Vision (its dynamic metadata would be
lost), interlaced video, 4:2:2 and 4:4:4 video, more than 10 bits per sample, and video that
is already AV1. Data tracks MP4 can't hold, such as QuickTime timecode, are left out in visual
mode, and the report says so.

Videos are processed one at a time after the images; `--preset` (0–13, default 6) trades
encoding time for size. Expect a multi-hour 4K video to take hours at the default.

Needs `ffmpeg` and `ffprobe` on `PATH`, built with libsvtav1, libvmaf and the streamhash
muxer (on Windows, the gyan.dev "full" build has all three; densify names anything missing).
Without them, videos stay pending and `densify resume` picks them up once ffmpeg is installed.

Known limitations:

- VMAF was designed for SDR video; for HDR its score is only a rough guide.
- ffmpeg stores an MP4's GPS location in a `loci` box, while Android galleries read the
  `©xyz` atom, so they may not show the location of a re-written MP4. Phone media work in
  milestone 6 will address this.
- Audio is copied as it is, even uncompressed PCM.

## Web app

`web/` is a Next.js app that runs the same Rust code, compiled to wasm, in Web Workers:
files never leave the device, and in production the Content-Security-Policy only allows
requests to the page's own origin. It handles images; video needs the CLI (and, from
milestone 5, the server). Needs the `wasm32-unknown-unknown` target and `wasm-bindgen-cli`
at the version in `Cargo.lock`.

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

The video tests generate clips with ffmpeg; without a suitable ffmpeg they pass and say they
were skipped.

On Windows, if the checkout lives under a long path, set `CARGO_TARGET_DIR` to a short
directory to avoid the linker's path-length limit (LNK1104).

## License

AGPL-3.0-or-later (required by `jxl-encoder`).

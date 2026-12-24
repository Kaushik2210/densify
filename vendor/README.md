# Vendored crates

## zenjxl-decoder 0.3.10 (BSD-3-Clause, see `zenjxl-decoder/LICENSE`)

Unmodified crates.io release except for one change, so it runs in the browser:
the decoder calls `std::time::Instant::now()` for optional phase timing, and on
`wasm32-unknown-unknown` that panics. The patch adds `src/util/clock.rs` (std's
`Instant` everywhere else, a zero-duration stand-in on that target) and points
the four files that used `std::time::Instant` at it:

- `src/api/inner/codestream_parser/sections.rs`
- `src/frame/decode.rs`
- `src/frame/render.rs`
- `src/util/profiling.rs`

Its `Cargo.toml` also allows the `deprecated` lint, so newer toolchains don't
warn about its `fetch_update` calls on every build.

`benches/` was dropped (with its `[[bench]]` entries) to keep the copy small.
Wired in through `[patch.crates-io]` in the root `Cargo.toml`. Remove this copy
and the patch once a release fixes the clock call upstream.

## ssimulacra2 0.5.1 (BSD-2-Clause, see `ssimulacra2/LICENSE`)

The crates.io release plus `src/stream.rs`, which adds
`compute_srgb_ssimulacra2_by_rows`. The original holds about 46 full-size `f32`
planes at once, 4.4 GB for a 24-megapixel photo, and wasm32 can address 4 GB. The
addition computes the same sums while rows stream through, and avoids `mul_add`
where there is no FMA instruction, as each one is then a library call. A test in
`crates/image/src/score.rs` compares the two.

`src/lib.rs` and `src/blur/` only expose what that file needs. `benches/`, the
unit test (its images aren't in the release) and the dev-dependencies were
dropped.

# densify

Shrink images and videos — including multi-hour videos and phone camera media — to the
smallest size that keeps their content. Rust core, web app + CLI. **Work in progress.**

Status: milestone 1 of 8 — workspace scaffold, job manifest, output verification, CLI skeleton.
Codecs (JPEG XL, AV1) arrive in milestones 2 and 4; until then `densify compress` records a
resumable job and leaves media entries pending.

## Guarantees (enforced in `densify-core`)

- Inputs are never modified or deleted; outputs are created with `create_new` and can't overwrite anything.
- Files are identified by magic bytes, never by extension.
- An output is kept only if it is smaller (and meets `--min-gain`); otherwise the original stands.
- Every output records a verification: BLAKE3/pixel match (exact) or SSIMULACRA2/VMAF (visual).
- The job manifest is rewritten atomically after each file, so `densify resume` picks up where a job stopped.

## Build

```sh
cargo test --workspace
cargo run -p densify-cli -- analyze ~/Pictures
cargo run -p densify-cli -- compress ~/Pictures --out ./densify-out --mode exact
```

On Windows, if the checkout lives under a long path, set `CARGO_TARGET_DIR` to a short
directory to avoid the linker's path-length limit (LNK1104).

## License

AGPL-3.0-or-later (required by `jxl-encoder`).

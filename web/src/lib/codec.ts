// densify's Rust core on the main thread, for the cheap parts of the analyze
// step: sniffing formats, pairing Live Photos, reading video headers. Loaded
// once, and only when needed; compression runs in workers (see pool.ts).

export type Codec = typeof import("../wasm/densify_wasm.js");

let codec: Promise<Codec> | null = null;

export function loadCodec(): Promise<Codec> {
  codec ??= import("../wasm/densify_wasm.js").then(async (m) => {
    await m.default({ module_or_path: new URL("../wasm/densify_wasm_bg.wasm", import.meta.url) });
    return m;
  });
  codec.catch(() => {
    codec = null;
  });
  return codec;
}

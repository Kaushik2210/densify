// densify's Rust core on the main thread, for the cheap parts of the analyze
// step: sniffing formats, pairing Live Photos, reading video headers. Loaded
// once, and only when needed; compression runs in workers (see pool.ts).

export type Codec = typeof import("../wasm/densify_wasm.js");

let compiled: Promise<WebAssembly.Module> | null = null;
let codec: Promise<Codec> | null = null;

async function compile(): Promise<WebAssembly.Module> {
  const url = new URL("../wasm/densify_wasm_bg.wasm", import.meta.url);
  const response = await fetch(url);
  if (!response.ok) throw new Error(`the server answered ${response.status}`);
  // Compiled while it downloads, unless a server sends it with another type.
  if (response.headers.get("content-type")?.startsWith("application/wasm")) return WebAssembly.compileStreaming(response);
  return WebAssembly.compile(await response.arrayBuffer());
}

/** The compiled codec, downloaded once and shared with every worker. */
export function loadModule(): Promise<WebAssembly.Module> {
  compiled ??= compile();
  compiled.catch(() => {
    compiled = null;
  });
  return compiled;
}

export function loadCodec(): Promise<Codec> {
  codec ??= Promise.all([import("../wasm/densify_wasm.js"), loadModule()]).then(async ([m, module]) => {
    await m.default({ module_or_path: module });
    return m;
  });
  codec.catch(() => {
    codec = null;
  });
  return codec;
}

/** Get the codec while the user is still choosing files, unless they're saving data. */
export function warmUp() {
  if ((navigator as { connection?: { saveData?: boolean } }).connection?.saveData) return;
  // Files added later try again, and say so if it fails.
  loadCodec().catch(() => undefined);
}

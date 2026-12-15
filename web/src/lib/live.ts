// Live Photo pairing before anything is compressed: a still and its video
// are one unit, so neither is compressed here on its own. Pairing runs the
// same Rust code as the CLI and server (by Apple's content identifier, then
// by the same name in the same folder).
import type { Picked } from "./collect";

type Codec = typeof import("../wasm/densify_wasm.js");

let codec: Promise<Codec> | null = null;

/** The wasm codec on the main thread, loaded once and only when needed. */
function loadCodec(): Promise<Codec> {
  codec ??= import("../wasm/densify_wasm.js").then(async (m) => {
    await m.default({ module_or_path: new URL("../wasm/densify_wasm_bg.wasm", import.meta.url) });
    return m;
  });
  return codec;
}

// Which files are worth reading for an identifier. Only a hint: what a file
// is gets decided from its bytes.
const STILL = /\.(jpe?g|heic|heif)$/i;
const VIDEO = /\.mov$/i;
/** JPEG keeps its EXIF in the first 64 KB. */
const JPEG_HEAD = 128 * 1024;
/** Larger files aren't read whole: a Live Photo's parts are a few MB. */
const MAX_READ = 200 * 1024 * 1024;

async function identifier(c: Codec, p: Picked): Promise<string> {
  const f = p.file;
  if (f.size > MAX_READ) return "";
  const part = /\.jpe?g$/i.test(p.path) ? f.slice(0, JPEG_HEAD) : f;
  try {
    return c.contentIdentifier(new Uint8Array(await part.arrayBuffer())) ?? "";
  } catch {
    return "";
  }
}

/** Live Photo pairs among `picked`, as a map from each half to the other. */
export async function findLivePhotos(picked: Picked[]): Promise<Map<number, number>> {
  const pairs = new Map<number, number>();
  const candidates = picked.flatMap((p, i) => (STILL.test(p.path) || VIDEO.test(p.path) ? [i] : []));
  const videos = candidates.map((i) => (VIDEO.test(picked[i].path) ? 1 : 0));
  if (!videos.includes(1) || !videos.includes(0)) return pairs;
  let c: Codec;
  try {
    c = await loadCodec();
  } catch {
    return pairs;
  }
  // One at a time, so a large drop never holds more than one file in memory.
  const ids: string[] = [];
  for (const i of candidates) ids.push(await identifier(c, picked[i]));
  const flat = c.pairLivePhotos(
    candidates.map((i) => picked[i].path),
    Uint8Array.from(videos),
    ids,
  );
  for (let k = 0; k + 1 < flat.length; k += 2) {
    const [still, video] = [candidates[flat[k]], candidates[flat[k + 1]]];
    pairs.set(still, video);
    pairs.set(video, still);
  }
  return pairs;
}

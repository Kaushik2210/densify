// Live Photo pairing before anything is compressed: a still and its video
// are one unit, so neither is compressed here on its own. Pairing runs the
// same Rust code as the CLI and server (by Apple's content identifier, then
// by the same name in the same folder).
import type { Picked } from "./collect";
import { type Codec, loadCodec } from "./codec";
import { findMoov } from "./media";

// Which files are worth reading for an identifier. Only a hint: what a file
// is gets decided from its bytes.
const STILL = /\.(jpe?g|heic|heif)$/i;
const VIDEO = /\.mov$/i;
/** JPEG keeps its EXIF in the first 64 KB. */
const JPEG_HEAD = 128 * 1024;
/** Larger stills aren't read whole: a Live Photo's are a few MB. */
const MAX_READ = 200 * 1024 * 1024;

async function identifier(c: Codec, p: Picked): Promise<string> {
  const f = p.file;
  try {
    // A video's identifier is in its header: the rest is never read.
    if (VIDEO.test(p.path)) {
      const moov = await findMoov(f);
      return moov ? (c.movIdentifier(moov) ?? "") : "";
    }
    if (f.size > MAX_READ) return "";
    const part = /\.jpe?g$/i.test(p.path) ? f.slice(0, JPEG_HEAD) : f;
    return c.contentIdentifier(new Uint8Array(await part.arrayBuffer())) ?? "";
  } catch {
    return "";
  }
}

/** Live Photo pairs among `picked`, as [still, video] indices. */
export async function findLivePhotos(picked: Picked[]): Promise<[number, number][]> {
  const pairs: [number, number][] = [];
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
    pairs.push([candidates[flat[k]], candidates[flat[k + 1]]]);
  }
  return pairs;
}

// What a dropped file is, and the parts of it the analyze step reads. Videos
// are never read whole: only their first bytes and their `moov` box.

export type Category =
  | "photo"
  | "heic"
  | "live-photo"
  | "motion-photo"
  | "video"
  | "dolby-vision"
  | "jxl"
  | "unsupported";

export const CATEGORY_LABEL: Record<Category, string> = {
  photo: "Photos",
  heic: "HEIC photos",
  "live-photo": "Live Photos",
  "motion-photo": "Motion Photos",
  video: "Videos",
  "dolby-vision": "Dolby Vision video",
  jxl: "JPEG XL",
  unsupported: "Not supported",
};

/** Display order of categories in summaries. */
export const CATEGORY_ORDER: Category[] = [
  "photo",
  "heic",
  "live-photo",
  "motion-photo",
  "video",
  "dolby-vision",
  "jxl",
  "unsupported",
];

/** Categories only the densify server (or CLI) can process. */
export const SERVER_CATEGORIES = new Set<Category>(["heic", "live-photo", "motion-photo", "video", "dolby-vision"]);

export function asCategory(s: string): Category {
  return (CATEGORY_ORDER as string[]).includes(s) ? (s as Category) : "unsupported";
}

/** Enough of the start of a file to tell its format. */
export const HEAD = 4096;

export async function readHead(file: Blob, n = HEAD): Promise<Uint8Array> {
  return new Uint8Array(await file.slice(0, n).arrayBuffer());
}

/**
 * How many pixels a JPEG or PNG has, from its headers. For other formats, or a
 * header that can't be followed, a guess from the file's size.
 */
export async function countPixels(file: Blob): Promise<number> {
  const b = await readHead(file, 256 * 1024);
  const v = new DataView(b.buffer, b.byteOffset, b.byteLength);
  if (b.length >= 24 && v.getUint32(0) === 0x89504e47) return v.getUint32(16) * v.getUint32(20);
  if (b.length >= 4 && v.getUint16(0) === 0xffd8) {
    // Segment by segment, so an EXIF thumbnail's own header isn't taken for it.
    for (let at = 2; at + 9 <= b.length && b[at] === 0xff; ) {
      const marker = b[at + 1];
      const isFrame = marker >= 0xc0 && marker <= 0xcf && marker !== 0xc4 && marker !== 0xc8 && marker !== 0xcc;
      if (isFrame) return v.getUint16(at + 5) * v.getUint16(at + 7);
      at += marker === 0xff ? 1 : 2 + v.getUint16(at + 2);
    }
  }
  return file.size * 2;
}

/** Larger `moov` boxes aren't read (a 10-hour phone video has about 20 MB). */
const MAX_MOOV = 96 * 1024 * 1024;

/**
 * The top-level `moov` box of an MP4 or MOV, found by walking box headers
 * with `Blob.slice`, so a multi-gigabyte file is never loaded. Null when
 * there's none (Matroska, WebM, AVI) or it can't be found.
 */
export async function findMoov(file: Blob): Promise<Uint8Array | null> {
  let at = 0;
  for (let boxes = 0; at + 8 <= file.size && boxes < 10_000; boxes++) {
    const h = new DataView(await file.slice(at, at + 16).arrayBuffer());
    let size = h.getUint32(0);
    const kind = String.fromCharCode(h.getUint8(4), h.getUint8(5), h.getUint8(6), h.getUint8(7));
    if (size === 1) {
      if (h.byteLength < 16) return null;
      size = h.getUint32(8) * 2 ** 32 + h.getUint32(12);
    } else if (size === 0) {
      size = file.size - at;
    }
    if (size < 8 || at + size > file.size) return null;
    if (kind === "moov") {
      return size > MAX_MOOV ? null : new Uint8Array(await file.slice(at, at + size).arrayBuffer());
    }
    // Every MP4/MOV starts with ftyp, wide, free, skip, mdat or moov.
    if (boxes === 0 && !["ftyp", "wide", "free", "skip", "mdat", "moov", "pnot"].includes(kind)) return null;
    at += size;
  }
  return null;
}

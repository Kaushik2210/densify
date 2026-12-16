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

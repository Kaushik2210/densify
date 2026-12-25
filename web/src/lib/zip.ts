// ZIPs of results made on this device. Entries are stored (JPEG XL is compressed
// already) and their checksums are known, so an archive is just small headers
// between the results: nothing is read or copied until the browser writes it.
// Where the browser can write to a file the user picks (File System Access), it
// goes straight there; elsewhere it's saved as a download.

export interface ZipFile {
  /** Path inside the archive, e.g. `Camera/IMG_0001.jxl`. */
  name: string;
  /** Under 4 GB, like any result made in a browser. */
  blob: Blob;
  crc: number;
}

const MAX16 = 0xffff;
const MAX32 = 0xffffffff;

/** Little-endian fields, as [bytes, value] pairs. */
function record(...fields: [2 | 4 | 8, number][]): Uint8Array<ArrayBuffer> {
  const out = new Uint8Array(fields.reduce((n, [size]) => n + size, 0));
  const v = new DataView(out.buffer);
  let at = 0;
  for (const [size, value] of fields) {
    if (size === 2) v.setUint16(at, value, true);
    else if (size === 4) v.setUint32(at, value, true);
    else v.setBigUint64(at, BigInt(value), true);
    at += size;
  }
  return out;
}

/** The archive as a Blob made of the files' own Blobs. ZIP64 past 4 GB or 65,534 files. */
export function zipBlob(files: ZipFile[], when = new Date()): Blob {
  const time = (when.getHours() << 11) | (when.getMinutes() << 5) | (when.getSeconds() >> 1);
  const date = ((when.getFullYear() - 1980) << 9) | ((when.getMonth() + 1) << 5) | when.getDate();
  const parts: BlobPart[] = [];
  const central: BlobPart[] = [];
  let offset = 0;
  let centralSize = 0;
  for (const { name, blob, crc } of files) {
    const path = new TextEncoder().encode(name);
    // Bit 11: the name is UTF-8.
    const shared: [2 | 4, number][] = [[2, 0x800], [2, 0], [2, time], [2, date], [4, crc], [4, blob.size], [4, blob.size], [2, path.length]];
    const local = record([4, 0x04034b50], [2, 20], ...shared, [2, 0]);
    parts.push(local, path, blob);

    const far = offset >= MAX32;
    const extra = far ? record([2, 1], [2, 8], [8, offset]) : record();
    const version = far ? 45 : 20;
    const entry = record([4, 0x02014b50], [2, version], [2, version], ...shared, [2, extra.length], [2, 0], [2, 0], [2, 0], [4, 0], [4, far ? MAX32 : offset]);
    central.push(entry, path, extra);
    centralSize += entry.length + path.length + extra.length;
    offset += local.length + path.length + blob.size;
  }
  const n = files.length;
  if (offset >= MAX32 || centralSize >= MAX32 || n >= MAX16) {
    central.push(
      record([4, 0x06064b50], [8, 44], [2, 45], [2, 45], [4, 0], [4, 0], [8, n], [8, n], [8, centralSize], [8, offset]),
      record([4, 0x07064b50], [4, 0], [8, offset + centralSize], [4, 1]),
    );
  }
  const [count, size, start] = [Math.min(n, MAX16), Math.min(centralSize, MAX32), Math.min(offset, MAX32)];
  const end = record([4, 0x06054b50], [2, 0], [2, 0], [2, count], [2, count], [4, size], [4, start], [2, 0]);
  return new Blob([...parts, ...central, end], { type: "application/zip" });
}

/** Save a Blob as a download. */
export function save(blob: Blob, name: string) {
  const href = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = href;
  a.download = name.split("/").pop() ?? name;
  a.click();
  setTimeout(() => URL.revokeObjectURL(href), 30_000);
}

type SavePicker = (o: {
  suggestedName: string;
  types: { description: string; accept: Record<string, string[]> }[];
}) => Promise<{ createWritable(): Promise<FileSystemWritableFileStream> }>;

/**
 * Zip `files` and save the archive as `name`. Call it straight from a click:
 * the save dialog needs one. Resolves false if the user cancelled.
 */
export async function saveZip(files: ZipFile[], name: string): Promise<boolean> {
  const zip = zipBlob(files);
  const picker = (window as unknown as { showSaveFilePicker?: SavePicker }).showSaveFilePicker;
  let sink: FileSystemWritableFileStream | null = null;
  if (picker) {
    try {
      const handle = await picker({
        suggestedName: name,
        types: [{ description: "ZIP archive", accept: { "application/zip": [".zip"] } }],
      });
      sink = await handle.createWritable();
    } catch (e) {
      if (e instanceof DOMException && e.name === "AbortError") return false;
    }
  }
  if (!sink) {
    save(zip, name);
    return true;
  }
  try {
    await sink.write(zip);
    await sink.close();
  } catch (e) {
    await sink.abort(e).catch(() => undefined);
    throw e;
  }
  return true;
}

/** `densify-20261216-0941.zip`, optionally with a word: `densify-photos-…`. */
export function zipName(word?: string): string {
  const d = new Date();
  const p = (n: number) => String(n).padStart(2, "0");
  const stamp = `${d.getFullYear()}${p(d.getMonth() + 1)}${p(d.getDate())}-${p(d.getHours())}${p(d.getMinutes())}`;
  return `densify-${word ? `${word}-` : ""}${stamp}.zip`;
}

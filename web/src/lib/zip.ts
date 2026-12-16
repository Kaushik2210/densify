// ZIPs of results made on this device, streamed with fflate: entries are
// stored (JPEG XL is compressed already). Where the browser can write to a
// file the user picks (File System Access), the archive goes straight there;
// elsewhere it's collected into a Blob and saved.
import { Zip, ZipPassThrough } from "fflate";

export interface ZipFile {
  /** Path inside the archive, e.g. `Camera/IMG_0001.jxl`. */
  name: string;
  blob: Blob;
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
}) => Promise<{ createWritable(): Promise<WritableStream<Uint8Array>> }>;

/**
 * Zip `files` and save the archive as `name`. Call it straight from a click:
 * the save dialog needs one. Resolves false if the user cancelled.
 */
export async function saveZip(files: ZipFile[], name: string): Promise<boolean> {
  const picker = (window as unknown as { showSaveFilePicker?: SavePicker }).showSaveFilePicker;
  let sink: WritableStreamDefaultWriter<Uint8Array> | null = null;
  if (picker) {
    try {
      const handle = await picker({
        suggestedName: name,
        types: [{ description: "ZIP archive", accept: { "application/zip": [".zip"] } }],
      });
      sink = (await handle.createWritable()).getWriter();
    } catch (e) {
      if (e instanceof DOMException && e.name === "AbortError") return false;
      sink = null; // fall back to a Blob
    }
  }

  const chunks: Uint8Array<ArrayBuffer>[] = [];
  let writes = Promise.resolve();
  const finished = new Promise<void>((resolve, reject) => {
    const zip = new Zip((err, chunk, final) => {
      if (err) return reject(err);
      if (sink) {
        const s = sink;
        writes = writes.then(() => s.write(chunk));
      } else {
        chunks.push(chunk as Uint8Array<ArrayBuffer>);
      }
      if (final) resolve();
    });
    (async () => {
      for (const f of files) {
        const entry = new ZipPassThrough(f.name);
        entry.mtime = Date.now();
        zip.add(entry);
        const reader = f.blob.stream().getReader();
        for (;;) {
          const { done, value } = await reader.read();
          if (done) break;
          entry.push(value);
          // Let writes to disk keep up.
          await writes;
        }
        entry.push(new Uint8Array(0), true);
      }
      zip.end();
    })().catch(reject);
  });

  try {
    await finished;
    await writes;
  } catch (e) {
    await sink?.abort(e).catch(() => undefined);
    throw e;
  }
  if (sink) await sink.close();
  else save(new Blob(chunks, { type: "application/zip" }), name);
  return true;
}

/** `densify-20261216-0941.zip`, optionally with a word: `densify-photos-…`. */
export function zipName(word?: string): string {
  const d = new Date();
  const p = (n: number) => String(n).padStart(2, "0");
  const stamp = `${d.getFullYear()}${p(d.getMonth() + 1)}${p(d.getDate())}-${p(d.getHours())}${p(d.getMinutes())}`;
  return `densify-${word ? `${word}-` : ""}${stamp}.zip`;
}

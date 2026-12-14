// Turns a drop (files and folders) into a flat list with relative paths.

export interface Picked {
  file: File;
  /** Path relative to what was dropped, e.g. `Camera/IMG_0001.jpg`. */
  path: string;
}

type Entry = FileSystemEntry;

function readAll(dir: FileSystemDirectoryEntry): Promise<Entry[]> {
  const reader = dir.createReader();
  const out: Entry[] = [];
  return new Promise((resolve, reject) => {
    const next = () =>
      reader.readEntries((batch) => {
        if (batch.length === 0) return resolve(out);
        out.push(...batch);
        next();
      }, reject);
    next();
  });
}

async function walk(entry: Entry, prefix: string, out: Picked[]) {
  if (entry.isFile) {
    const file = await new Promise<File>((res, rej) => (entry as FileSystemFileEntry).file(res, rej));
    out.push({ file, path: prefix + entry.name });
  } else if (entry.isDirectory) {
    const children = await readAll(entry as FileSystemDirectoryEntry);
    children.sort((a, b) => a.name.localeCompare(b.name));
    for (const child of children) await walk(child, `${prefix}${entry.name}/`, out);
  }
}

export async function fromDataTransfer(dt: DataTransfer): Promise<Picked[]> {
  const entries = [...dt.items]
    .filter((i) => i.kind === "file")
    .map((i) => i.webkitGetAsEntry?.())
    .filter((e): e is Entry => !!e);
  if (entries.length === 0) return fromFiles(dt.files);
  const out: Picked[] = [];
  for (const e of entries) await walk(e, "", out);
  return out;
}

export function fromFiles(files: FileList | File[]): Picked[] {
  return [...files].map((file) => ({ file, path: file.webkitRelativePath || file.name }));
}

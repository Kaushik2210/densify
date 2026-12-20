import path from "node:path";

/** Test media, made by setup.ts with ffmpeg. */
export const MEDIA = path.join(import.meta.dirname, ".media");
export const media = (name: string) => path.join(MEDIA, name);

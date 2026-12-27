import { test } from "node:test";
import assert from "node:assert/strict";
import zlib from "node:zlib";
import { unzipSync } from "fflate";
import { formatBytes, formatSaved, formatSeconds, outputName } from "../src/lib/format.ts";
import { countPixels } from "../src/lib/media.ts";

test("bytes use decimal units like the CLI", () => {
  assert.equal(formatBytes(0), "0 B");
  assert.equal(formatBytes(999), "999 B");
  assert.equal(formatBytes(1000), "1.0 kB");
  assert.equal(formatBytes(631_509), "632 kB");
  assert.equal(formatBytes(4_200_000), "4.2 MB");
  assert.equal(formatBytes(-1), "–");
});

test("saved percentage never rounds a real file to 100%", () => {
  assert.equal(formatSaved(1000, 437), "56%");
  assert.equal(formatSaved(100_000, 1), ">99%");
  assert.equal(formatSaved(0, 0), "0%");
});

test("seconds", () => {
  assert.equal(formatSeconds(0.2), "1 ms");
  assert.equal(formatSeconds(3240), "3.2 s");
});

test("output names swap the extension, keep folders and dedupe", () => {
  assert.equal(outputName("photo.JPG", "jxl"), "photo.jxl");
  assert.equal(outputName("trip/day1/a.b.png", "jxl"), "trip/day1/a.b.jxl");
  assert.equal(outputName(".hidden", "jxl"), ".hidden.jxl");
  assert.equal(outputName("a.jpg", "jxl", new Set(["a.jxl", "a-1.jxl"])), "a-2.jxl");
});

test("ranges, clocks and names read naturally", async () => {
  const { formatRange, formatSavedRange, formatClock, formatLeft, baseName } = await import("../src/lib/format.ts");
  assert.equal(formatLeft(20_000), "less than a minute left");
  assert.equal(formatLeft(61_000), "about 1 min left");
  assert.equal(formatLeft(8.6 * 60_000), "about 9 min left");
  assert.equal(formatLeft(125 * 60_000), "about 2 h 5 min left");
  assert.equal(formatLeft(119.8 * 60_000), "about 2 h left");
  assert.equal(formatRange(1_200_000, 1_600_000), "1.2 – 1.6 MB");
  assert.equal(formatRange(800_000, 1_600_000), "800 kB – 1.6 MB");
  assert.equal(formatRange(5000, 5000), "5.0 kB");
  assert.equal(formatSavedRange(1000, 550, 800), "20–45%");
  assert.equal(formatSavedRange(1000, 1000, 1000), "0%");
  assert.equal(formatClock(75), "1:15");
  assert.equal(formatClock(3725), "1:02:05");
  assert.equal(baseName("DCIM/100APPLE/IMG_0001.HEIC"), "IMG_0001.HEIC");
});

test("ZIPs open elsewhere, with the right names, contents and checksums", async () => {
  const { crc32 } = await import("../src/lib/crc.ts");
  const { zipBlob } = await import("../src/lib/zip.ts");
  assert.equal(crc32(new TextEncoder().encode("123456789")), 0xcbf43926);
  assert.equal(crc32(new Uint8Array(0)), 0);
  const files = new Map([
    ["trip/día 1.jxl", Uint8Array.from({ length: 70_001 }, (_, i) => (i * 7) % 251)],
    ["empty.jxl", new Uint8Array(0)],
  ]);
  const zip = zipBlob([...files].map(([name, data]) => ({ name, blob: new Blob([data]), crc: crc32(data) })));
  for (const [name, data] of files) assert.equal(crc32(data), zlib.crc32(data), name);
  const opened = unzipSync(new Uint8Array(await zip.arrayBuffer()));
  assert.deepEqual(Object.keys(opened), [...files.keys()]);
  for (const [name, data] of files) assert.deepEqual(Buffer.from(opened[name]), Buffer.from(data));
});

test("pixels are read from JPEG and PNG headers, not from a thumbnail's", async () => {
  const frame = (w, h) => [0xff, 0xc2, 0, 17, 8, h >> 8, h & 255, w >> 8, w & 255, 3];
  const thumbnail = [0xff, 0xd8, ...frame(160, 120)];
  const exif = [0xff, 0xe1, 0, 2 + thumbnail.length, ...thumbnail];
  const jpeg = new Uint8Array([0xff, 0xd8, ...exif, ...frame(6000, 4000), 0, 0, 0]);
  assert.equal(await countPixels(new Blob([jpeg])), 24_000_000);

  const png = new Uint8Array(33);
  png.set([0x89, 0x50, 0x4e, 0x47, 13, 10, 26, 10, 0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52]);
  new DataView(png.buffer).setUint32(16, 4000);
  new DataView(png.buffer).setUint32(20, 3000);
  assert.equal(await countPixels(new Blob([png])), 12_000_000);

  // Anything else is judged by its size.
  assert.equal(await countPixels(new Blob([new Uint8Array(500)])), 1000);
  assert.equal(await countPixels(new Blob([])), 0);
});

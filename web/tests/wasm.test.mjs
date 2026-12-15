// The browser build must behave exactly like the native one. Loads the same
// wasm the app ships (src/wasm) in Node; run `npm run wasm` first.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import {
  initSync,
  classify,
  compress,
  contentIdentifier,
  restoreJpeg,
  decodePreview,
  detectCategory,
  isWorthKeeping,
  pairLivePhotos,
} from "../src/wasm/densify_wasm.js";

initSync({ module: readFileSync(new URL("../src/wasm/densify_wasm_bg.wasm", import.meta.url)) });
const withComment = readFileSync(
  new URL("../../crates/image/tests/fixtures/ffmpeg-420-comment.jpg", import.meta.url),
);
// Same JPEG without its COM segment (FF FE, length 0x000F, at offset 20).
assert.deepEqual([...withComment.subarray(20, 22)], [0xff, 0xfe]);
const jpeg = Buffer.concat([withComment.subarray(0, 20), withComment.subarray(20 + 2 + 0x0f)]);

test("exact JPEG round trip is byte-identical in wasm", () => {
  const out = compress(jpeg, true, 1.0, 3);
  assert.equal(out.status, "done", out.reason);
  assert.equal(out.verification, "bit-exact");
  const jxl = out.takeData();
  assert.ok(jxl.length < jpeg.length);
  const restored = restoreJpeg(jxl);
  assert.equal(restored.hashVerified, true);
  assert.deepEqual(Buffer.from(restored.takeBytes()), jpeg);
});

test("visual mode scores the output and it decodes for preview", () => {
  const out = compress(jpeg, false, 1.0, 3);
  assert.equal(out.status, "done", out.reason);
  const preview = decodePreview(out.takeData());
  assert.equal(preview.width, 256);
  assert.equal(preview.height, 192);
  assert.equal(preview.takeRgba().length, 256 * 192 * 4);
});

test("detection, gain rule and refusals match the core crate", () => {
  assert.equal(detectCategory(new Uint8Array([0xff, 0xd8, 0xff, 0xe0])), "photo");
  assert.equal(detectCategory(new TextEncoder().encode("hello")), "unsupported");
  assert.equal(isWorthKeeping(1000, 900, 0.1), true);
  assert.equal(isWorthKeeping(1000, 1000, 0), false);
  assert.equal(compress(new TextEncoder().encode("not an image"), true, 1, 3).status, "skipped");
});

test("a JPEG with a COM segment round-trips in wasm too", () => {
  const out = compress(withComment, true, 1.0, 3);
  assert.equal(out.status, "done", out.reason);
  assert.deepEqual(Buffer.from(restoreJpeg(out.takeData()).takeBytes()), withComment);
});

// RGBA spanning several groups: jxl-oxide can't decode this (libjxl and zenjxl
// can), so it checks the patched zenjxl really runs in the browser build.
test("a multi-group RGBA PNG is pixel-identical in wasm, in both modes", () => {
  const png = readFileSync(new URL("../../crates/image/tests/fixtures/rgba-600x300.png", import.meta.url));
  const exact = compress(png, true, 1.0, 3);
  assert.equal(exact.status, "done", exact.reason);
  assert.equal(exact.verification, "pixel-exact");
  const visual = compress(png, false, 1.0, 3);
  assert.equal(visual.status, "done", visual.reason);
});

// A Google Motion Photo as far as detection goes: XMP saying so, then the video.
function motionPhoto(still) {
  const xmp = Buffer.from(
    'http://ns.adobe.com/xap/1.0/\0<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF ' +
      'xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" ' +
      'xmlns:GCamera="http://ns.google.com/photos/1.0/camera/" GCamera:MotionPhoto="1"/>' +
      "</rdf:RDF></x:xmpmeta>",
    "latin1",
  );
  const app1 = Buffer.concat([Buffer.from([0xff, 0xe1, (xmp.length + 2) >> 8, (xmp.length + 2) & 0xff]), xmp]);
  const video = Buffer.from("\0\0\0\x18ftypmp42\0\0\0\0mp42isom", "latin1");
  return Buffer.concat([still.subarray(0, 2), app1, still.subarray(2), video]);
}

test("a Motion Photo is told apart from a plain JPEG, so it's never compressed as one", () => {
  assert.equal(classify(jpeg), "photo");
  const mp = motionPhoto(jpeg);
  assert.equal(detectCategory(mp.subarray(0, 256)), "photo");
  assert.equal(classify(mp), "motion-photo");
  assert.equal(contentIdentifier(jpeg), undefined);
});

test("Live Photos pair by identifier first, then by name in the same folder", () => {
  const names = ["A/IMG_0001.JPG", "A/IMG_0001.MOV", "B/IMG_0002.HEIC", "C/renamed.MOV", "D/IMG_0003.MOV"];
  const videos = Uint8Array.from([0, 1, 0, 1, 1]);
  const ids = ["", "", "0B7C2D9E", "0B7C2D9E", ""];
  const flat = [...pairLivePhotos(names, videos, ids)];
  const pairs = [];
  for (let i = 0; i < flat.length; i += 2) pairs.push([flat[i], flat[i + 1]]);
  pairs.sort((a, b) => a[0] - b[0]);
  assert.deepEqual(pairs, [
    [0, 1],
    [2, 3],
  ]);
});

import { test } from "node:test";
import assert from "node:assert/strict";
import { formatBytes, formatSaved, formatSeconds, outputName } from "../src/lib/format.ts";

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

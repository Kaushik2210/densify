import { test } from "node:test";
import assert from "node:assert/strict";
import { combine, fromView, memoryNeeded, outcome, plan, route, summarize, timeLeft, totals, unsaved } from "../src/lib/batch.ts";
import { CATEGORY_ORDER } from "../src/lib/media.ts";
import { DEFAULT_SETTINGS as S } from "../src/lib/protocol.ts";

const server = { version: "0.1.0", self_hosted: true, modes: ["exact", "visual"], max_upload_bytes: 5e9, max_video_minutes: 30, retention_hours: 24 };
const est = (low, high, basis = "typical", note = "") => ({ low, high, basis, note });

test("photos stay on the device; phone media and video go to the server", () => {
  assert.deepEqual(route({ category: "photo", largest: 1 }, S, null), { where: "device" });
  assert.deepEqual(route({ category: "jxl", largest: 1 }, S, null), { where: "device" });
  for (const category of ["heic", "video", "live-photo", "motion-photo", "dolby-vision"]) {
    const facts = { category, largest: 1e6, duration: 60, estimate: est(1, 2) };
    assert.equal(route(facts, { ...S, dolbyVision: "base-layer" }, server).where, "server", category);
  }
});

test("nothing is uploaded that would only come back unchanged", () => {
  const facts = { category: "heic", largest: 1e6, estimate: est(1e6, 1e6, "kept", "exact mode keeps HEIC as it is") };
  assert.deepEqual(route(facts, S, server), { where: "none", why: "exact mode keeps HEIC as it is" });
  assert.equal(route({ category: "live-photo", largest: 1 }, { ...S, livePhoto: "keep" }, server).where, "none");
  assert.equal(route({ category: "motion-photo", largest: 1 }, { ...S, motionPhoto: "keep" }, server).where, "none");
  assert.equal(route({ category: "unsupported", largest: 1 }, S, server).where, "none");
});

test("server limits, missing tools and a missing server are explained", () => {
  const video = { category: "video", largest: 1e6, duration: 60, estimate: est(1, 2) };
  assert.equal(route(video, S, undefined).where, "server");
  assert.match(route(video, S, null).why, /no server answered/);
  assert.match(route(video, S, { ...server, modes: ["exact"] }).why, /can't do visual mode/);
  assert.match(route({ ...video, largest: 6e9 }, S, server).why, /5\.0 GB upload limit/);
  assert.match(route({ ...video, duration: 31 * 60 }, S, server).why, /30-minute limit/);
  assert.equal(route({ ...video, duration: 31 * 60 }, S, { ...server, max_video_minutes: null }).where, "server");
});

test("a Live Photo's estimate adds its halves and keeps the weaker basis", () => {
  const e = combine(est(100, 200, "sampled", "a"), est(1000, 3000, "typical", "b"));
  assert.deepEqual(e, { low: 1100, high: 3200, basis: "typical", note: "a; b" });
  assert.equal(combine(est(1, 1, "kept"), est(5, 9, "measured")).basis, "measured");
  assert.equal(combine(est(1, 1, "kept"), est(2, 2, "kept")).basis, "kept");
});

const item = (id, category, size, status, extra = {}) => ({
  id,
  path: `f${id}`,
  file: null,
  size,
  category,
  status,
  where: "device",
  ...extra,
});

test("the analyze table groups waiting files and counts unprocessed ones at full size", () => {
  const items = [
    item(1, "photo", 1000, "ready", { estimate: est(600, 700, "sampled") }),
    item(2, "photo", 1000, "estimating"),
    item(3, "video", 10_000, "ready", { where: "server", estimate: est(3000, 6000) }),
    item(4, "video", 5000, "ready", { where: "none", why: "too long", estimate: est(1000, 2000) }),
    item(5, "jxl", 400, "ready", { estimate: est(400, 400, "kept") }),
    item(6, "photo", 9999, "done", { outputSize: 1 }),
  ];
  const rows = summarize(items, CATEGORY_ORDER);
  assert.deepEqual(
    rows.map((r) => [r.category, r.files, r.bytes, r.low, r.high, r.pending]),
    [
      ["photo", 2, 2000, 1600, 1700, 1],
      ["video", 2, 15_000, 8000, 11_000, 0],
      ["jxl", 1, 400, 400, 400, 0],
    ],
  );
  assert.deepEqual(rows[1].where, { device: 0, server: 1, none: 1 });
  assert.deepEqual(totals(rows), { files: 4, bytes: 17_000, low: 9600, high: 12_700, pending: 1 });
  const p = plan(items);
  assert.deepEqual([p.waiting, p.device, p.server, p.none, p.uploadBytes], [5, 3, 1, 1, 10_000]);
});

test("results count savings only for files that were compressed", () => {
  const o = outcome([
    item(1, "photo", 1000, "done", { outputSize: 400 }),
    item(2, "jxl", 300, "done", { outputSize: 380 }),
    item(3, "video", 5000, "nogain"),
    item(4, "heic", 100, "failed"),
    item(5, "video", 100, "working"),
    item(6, "photo", 100, "ready"),
  ]);
  assert.deepEqual(o, { started: 5, running: 1, done: 1, restored: 1, kept: 1, failed: 1, inBytes: 1000, outBytes: 400 });
});

test("server job views map onto files", () => {
  const view = {
    id: "j1",
    kind: "video",
    mode: "visual",
    input_size: 100,
    notes: ["n"],
  };
  assert.equal(fromView({ ...view, status: "queued", queue_position: 2 }).stage, "queued on the server, number 2");
  assert.deepEqual(
    [fromView({ ...view, status: "running", stage: "encoding", fraction: 0.4 })].map((p) => [p.status, p.stage, p.progress])[0],
    ["working", "encoding", 0.4],
  );
  const done = fromView({
    ...view,
    status: "done",
    output_size: 40,
    verification: { kind: "vmaf", score: 95.3, target: 95 },
    outputs: [{ download: "/api/jobs/j1/download", file_name: "a.mp4", size: 40 }],
    frames: [{ at: 1, before: "/b", after: "/a" }],
  });
  assert.deepEqual(done.quality, { kind: "vmaf", score: 95.3, target: 95 });
  assert.deepEqual(done.outputs, [{ name: "a.mp4", size: 40, href: "/api/jobs/j1/download" }]);
  assert.equal(done.frames.length, 1);
  assert.equal(fromView({ ...view, status: "failed", message: "ffmpeg stopped" }).reason, "ffmpeg stopped");
  assert.equal(fromView({ ...view, status: "cancelled" }).reason, "stopped");
});

test("time left follows the pace of this run", () => {
  const photo = (o) => ({ id: 1, path: "a.jpg", size: 10, where: "device", started: 1000, ...o });
  const done = photo({ status: "done", ended: 61_000 });
  const working = photo({ status: "working" });
  const queued = photo({ status: "queued" });

  // Nothing finished yet, or nothing running: no guess.
  assert.equal(timeLeft([working, queued], 30_000), undefined);
  assert.equal(timeLeft([done], 70_000), undefined);
  // A photo a minute: two to go, the first of them half way.
  assert.equal(timeLeft([done, working, queued], 91_000), 90_000);
  // Slower than expected: it waits at one photo less, rather than reach zero.
  assert.equal(timeLeft([done, working, queued], 400_000), 60_000);
  // Bigger files take longer.
  assert.equal(timeLeft([done, photo({ status: "working", size: 20 })], 61_000), 120_000);
  // An earlier run doesn't count, and neither do files that never ran.
  const earlier = photo({ status: "done", started: 0, ended: 900 });
  assert.equal(timeLeft([earlier, working], 30_000), undefined);
  assert.equal(timeLeft([photo({ status: "skipped", ended: 1001 }), working], 30_000), undefined);
  // The server reports its own progress.
  assert.equal(timeLeft([done, working, photo({ status: "working", where: "server" })], 91_000), undefined);
});

test("results made here count as unsaved until they're downloaded", () => {
  const out = { name: "a.jxl", size: 1 };
  const made = { status: "done", where: "device", outputs: [{ ...out, blob: {} }] };
  assert.equal(unsaved([made, { ...made, saved: true }, { ...made, status: "working" }]), 1);
  assert.equal(unsaved([{ status: "done", where: "server", outputs: [{ ...out, href: "/x" }] }]), 0);
});

test("two 24-megapixel camera photos fit a 16 GB computer's share, and no format is underestimated", () => {
  const pixels = 6016 * 4016;
  const need = (over, jpeg) => memoryNeeded("compress", { ...S, ...over }, { pixels, jpeg });
  const share = 16 * 0.25 * 2 ** 30;
  assert.ok(2 * need({ mode: "visual", effort: 5 }, true) < share);
  // Peaks measured on a photo this size, in bytes.
  assert.ok(need({ mode: "visual", effort: 5 }, true) > 1307 * 2 ** 20);
  assert.ok(need({ mode: "visual", effort: 7 }, true) > 2137 * 2 ** 20);
  assert.ok(need({ mode: "exact" }, true) < need({ mode: "visual", effort: 5 }, true));
  assert.ok(need({ mode: "visual", effort: 5 }, false) > need({ mode: "visual", effort: 7 }, true));
});

import { readFileSync } from "node:fs";
import { expect, test, type Download, type Page } from "@playwright/test";
import { media } from "./media";

const bytes = async (d: Download) => readFileSync(await d.path());

function isJxl(b: Buffer) {
  const codestream = b[0] === 0xff && b[1] === 0x0a;
  const container = b.subarray(4, 12).equals(Buffer.from("JXL \r\n\x87\n", "latin1"));
  return codestream || container;
}

/** Click `button` and wait for the download it starts. */
async function download(page: Page, button: ReturnType<Page["getByRole"]>) {
  const started = page.waitForEvent("download");
  await button.click();
  return started;
}

/** Requests that could carry file contents: anything but GET and HEAD. */
function watchWrites(page: Page) {
  const writes: string[] = [];
  page.on("request", (r) => {
    if (!["GET", "HEAD"].includes(r.method())) writes.push(`${r.method()} ${new URL(r.url()).pathname}`);
  });
  return writes;
}

test("photos are compressed in the browser and never uploaded", async ({ page }) => {
  // Chromium would stream the ZIP to a file picked in a native save dialog,
  // which a test can't answer; without it the ZIP is a plain download, as in
  // Firefox and Safari.
  await page.addInitScript(() => {
    delete (window as { showSaveFilePicker?: unknown }).showSaveFilePicker;
  });
  const writes = watchWrites(page);
  await page.goto("/");
  await expect(page.getByText("Photos are processed locally and never uploaded.")).toBeVisible();

  await page.locator("input[type=file][multiple]").setInputFiles([media("photo.jpg"), media("scan.png")]);
  await page.getByRole("button", { name: "Start (2 files)" }).click();
  await expect(page.getByRole("heading", { name: "Results" })).toBeVisible({ timeout: 90_000 });
  await expect(page.getByText("2 compressed · 0 kept as they were", { exact: true })).toBeVisible();
  await expect(page.getByText("on this device, never uploaded").first()).toBeVisible();

  const one = await download(page, page.getByRole("button", { name: "Download photo.jxl" }));
  expect(one.suggestedFilename()).toBe("photo.jxl");
  const jxl = await bytes(one);
  expect(isJxl(jxl)).toBe(true);
  expect(jxl.length).toBeLessThan(readFileSync(media("photo.jpg")).length);

  const all = await download(page, page.getByRole("button", { name: "Download all (2) .zip" }));
  const zip = await bytes(all);
  expect(zip.subarray(0, 4).toString("latin1")).toBe("PK\x03\x04");
  expect(zip.includes("photo.jxl")).toBe(true);
  expect(zip.includes("scan.jxl")).toBe(true);

  expect(writes, "no file contents sent anywhere").toEqual([]);
});

test("results that aren't saved yet are hard to lose", async ({ page }) => {
  await page.goto("/");
  const title = await page.title();
  await page.locator("input[type=file][multiple]").setInputFiles([media("photo.jpg"), media("scan.png")]);
  await page.getByRole("button", { name: "Start (2 files)" }).click();
  // Seen from another tab, the title says how far it is.
  await expect(page).toHaveTitle(/^\([01]\/2\) /);
  await expect(page.getByText("These 2 results are only in this tab until you download them.")).toBeVisible({ timeout: 90_000 });
  await expect(page).toHaveTitle(title);

  // Leaving asks first. Staying keeps the results.
  const asked = page.waitForEvent("dialog");
  const leaving = page.evaluate(() => location.reload());
  const dialog = await asked;
  expect(dialog.type()).toBe("beforeunload");
  await dialog.dismiss();
  await leaving;

  // One saved, one still to lose: clearing takes a second press.
  await download(page, page.getByRole("button", { name: "Download photo.jxl" }));
  await expect(page.getByText("This result is only in this tab until you download it.")).toBeVisible();
  await page.getByRole("button", { name: "Clear list" }).click();
  await expect(page.getByRole("list", { name: "Files" })).toBeVisible();
  await page.getByRole("button", { name: "Clear 1 unsaved result?" }).click();
  await expect(page.getByRole("list", { name: "Files" })).toBeHidden();
});

test("an exact-mode JPEG restores to the identical file", async ({ page }) => {
  const writes = watchWrites(page);
  await page.goto("/");
  // The radio itself is visually hidden inside its label.
  await page.getByText("Exact", { exact: true }).click();
  await expect(page.getByRole("radio", { name: "Exact" })).toBeChecked();
  await page.locator("input[type=file][multiple]").setInputFiles(media("photo.jpg"));
  await page.getByRole("button", { name: "Start (1 file)" }).click();
  await expect(page.getByText("1 compressed · 0 kept as they were", { exact: true })).toBeVisible({
    timeout: 90_000,
  });
  const jxl = await bytes(await download(page, page.getByRole("button", { name: "Download photo.jxl" })));
  expect(isJxl(jxl)).toBe(true);

  await page.getByRole("link", { name: "Restore" }).click();
  await expect(page).toHaveURL(/\/restore\/$/);
  await page
    .locator("input[type=file][multiple]")
    .setInputFiles({ name: "photo.jxl", mimeType: "image/jxl", buffer: jxl });
  await expect(page.getByRole("heading", { name: "Restored" })).toBeVisible({ timeout: 60_000 });
  const jpeg = await download(page, page.getByRole("button", { name: /^Download photo\.jpe?g$/ }));
  expect((await bytes(jpeg)).equals(readFileSync(media("photo.jpg")))).toBe(true);

  expect(writes).toEqual([]);
});

test("a video is uploaded, compressed on the server and downloaded", async ({ page }) => {
  test.setTimeout(5 * 60_000);
  await page.goto("/");
  await page.locator("input[type=file][multiple]").setInputFiles(media("clip.mp4"));
  await page.getByRole("button", { name: "Start (1 file)" }).click();

  // Resumable upload, then the job's progress over SSE until it is verified.
  await expect(page.getByRole("heading", { name: "Results" })).toBeVisible({ timeout: 4 * 60_000 });
  await expect(page.getByText("1 compressed · 0 kept as they were", { exact: true })).toBeVisible();
  await expect(page.getByText(/VMAF \d+(\.\d)?/).first()).toBeVisible();

  const video = await download(page, page.getByRole("button", { name: /^Download clip\.(mp4|mkv)$/ }));
  const out = await bytes(video);
  expect(out.subarray(4, 8).toString("latin1")).toBe("ftyp");
  expect(out.length).toBeLessThan(readFileSync(media("clip.mp4")).length);

  const all = await download(page, page.getByRole("button", { name: "Download all (1) .zip" }));
  expect((await bytes(all)).subarray(0, 4).toString("latin1")).toBe("PK\x03\x04");
});

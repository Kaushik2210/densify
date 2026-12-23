import { defineConfig, devices } from "@playwright/test";

// End-to-end tests run against the densify server serving the static export,
// as in the Docker image: build the app first (`npm run wasm && npm run build`).
// The server comes from `cargo run`, or DENSIFY_SERVER_BIN when set, and
// needs ffmpeg with SVT-AV1 and libvmaf on PATH for the video test.
// PLAYWRIGHT_CHANNEL picks an installed browser instead of Playwright's
// Chromium, e.g. `msedge` or `chrome`. E2E_ALL_BROWSERS adds Firefox and WebKit,
// Safari's engine, as in CI.
const port = Number(process.env.E2E_PORT ?? 8090);
const baseURL = `http://127.0.0.1:${port}`;

export default defineConfig({
  testDir: "e2e",
  globalSetup: "./e2e/setup.ts",
  fullyParallel: false,
  workers: 1,
  forbidOnly: !!process.env.CI,
  retries: process.env.CI ? 1 : 0,
  reporter: process.env.CI ? [["list"], ["html", { open: "never" }]] : "list",
  timeout: 120_000,
  use: {
    baseURL,
    trace: "retain-on-failure",
    acceptDownloads: true,
  },
  projects: [
    {
      name: "chromium",
      use: { ...devices["Desktop Chrome"], channel: process.env.PLAYWRIGHT_CHANNEL || undefined },
    },
    ...(process.env.E2E_ALL_BROWSERS
      ? [
          {
            name: "firefox",
            use: {
              ...devices["Desktop Firefox"],
              // Firefox saves a .jxl and also shows it in a new tab, and Playwright
              // doesn't report that as a download. The default list, minus jxl.
              launchOptions: {
                firefoxUserPrefs: { "browser.download.viewableInternally.enabledTypes": "xml,svg,webp,avif" },
              },
            },
          },
          { name: "webkit", use: { ...devices["Desktop Safari"] } },
        ]
      : []),
  ],
  webServer: {
    command: "node e2e/serve.mjs",
    url: `${baseURL}/api/info`,
    env: { E2E_PORT: String(port) },
    // The first `cargo run` compiles the server.
    timeout: 15 * 60_000,
    reuseExistingServer: !process.env.CI,
    stdout: "pipe",
    stderr: "pipe",
  },
});

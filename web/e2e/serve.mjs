// Starts densify-server for the end-to-end tests: the static export in web/out
// served from the API's origin, with a fresh data directory each run.
import { spawn } from "node:child_process";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";

const web = path.resolve(import.meta.dirname, "..");
const root = path.dirname(web);
const out = path.join(web, "out");
if (!existsSync(path.join(out, "index.html"))) {
  console.error("web/out is missing: run `npm run wasm && npm run build` first");
  process.exit(1);
}
const port = process.env.E2E_PORT ?? "8090";
const data = mkdtempSync(path.join(tmpdir(), "densify-e2e-"));
const bin = process.env.DENSIFY_SERVER_BIN;
const [cmd, args] = bin ? [bin, []] : ["cargo", ["run", "--quiet", "-p", "densify-server"]];

const server = spawn(cmd, args, {
  cwd: root,
  stdio: "inherit",
  env: {
    ...process.env,
    BIND: `127.0.0.1:${port}`,
    DATA_DIR: data,
    STATIC_DIR: out,
    ALLOWED_ORIGIN: `http://127.0.0.1:${port}`,
    SELF_HOSTED: "true",
    // SVT-AV1's fastest useful preset: the test checks the flow, not the encode.
    PRESET: "12",
  },
});
const stop = () => server.kill();
process.on("SIGINT", stop);
process.on("SIGTERM", stop);
server.on("exit", (code, signal) => {
  rmSync(data, { recursive: true, force: true });
  process.exit(code ?? (signal ? 1 : 0));
});

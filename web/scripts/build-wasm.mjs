// Builds crates/wasm for the browser and writes the wasm-bindgen glue into
// src/wasm/. Needs rustup's wasm32-unknown-unknown target and wasm-bindgen-cli
// at the same version as the wasm-bindgen crate (see Cargo.lock).
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import path from "node:path";

const root = path.resolve(fileURLToPath(new URL("../..", import.meta.url)));
const out = path.join(root, "web", "src", "wasm");
const run = (cmd, args) => execFileSync(cmd, args, { cwd: root, stdio: "inherit" });

run("cargo", ["build", "-p", "densify-wasm", "--target", "wasm32-unknown-unknown", "--release"]);
const meta = JSON.parse(
  execFileSync("cargo", ["metadata", "--format-version", "1", "--no-deps"], { cwd: root }).toString(),
);
const wasm = path.join(meta.target_directory, "wasm32-unknown-unknown", "release", "densify_wasm.wasm");
run("wasm-bindgen", ["--target", "web", "--out-dir", out, "--omit-default-module-path", wasm]);
console.log(`wasm written to ${path.relative(root, out)}`);

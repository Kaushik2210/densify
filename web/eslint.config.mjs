import nextVitals from "eslint-config-next/core-web-vitals";
import nextTs from "eslint-config-next/typescript";
import { defineConfig, globalIgnores } from "eslint/config";

export default defineConfig([
  ...nextVitals,
  ...nextTs,
  {
    // A static export has no image optimizer, and every <img> here shows a
    // blob: URL or a frame from the densify server.
    rules: { "@next/next/no-img-element": "off" },
  },
  globalIgnores([".next/**", "out/**", "src/wasm/**", "test-results/**", "playwright-report/**", "next-env.d.ts"]),
]);

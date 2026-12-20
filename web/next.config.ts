import type { NextConfig } from "next";

// A static export: the densify server serves it from its own origin
// (STATIC_DIR), as in the Docker image, and sends the page's security headers,
// including the Content-Security-Policy that keeps photos on the device (see
// crates/server/src/web.rs). Hosting the files anywhere else means setting
// those headers there.
const config: NextConfig = {
  output: "export",
  // /about/ is written as about/index.html, which any static server finds.
  trailingSlash: true,
  images: { unoptimized: true },
};

export default config;

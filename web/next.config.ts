import type { NextConfig } from "next";

// In production the page may only talk to its own origin, plus the densify
// server when it lives elsewhere (NEXT_PUBLIC_DENSIFY_SERVER). Photos are
// compressed in a Web Worker and never uploaded, and the CSP makes that
// checkable in devtools.
const server = process.env.NEXT_PUBLIC_DENSIFY_SERVER ? new URL(process.env.NEXT_PUBLIC_DENSIFY_SERVER).origin : "";
const self = server ? `'self' ${server}` : "'self'";
const csp = [
  "default-src 'self'",
  "script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval'",
  "worker-src 'self' blob:",
  "style-src 'self' 'unsafe-inline'",
  `img-src ${self} blob: data:`,
  `connect-src ${self}`,
  // Server downloads and its ZIP land in a hidden frame, via a form for the ZIP.
  `frame-src ${self}`,
  `form-action ${self}`,
  "object-src 'none'",
  "base-uri 'self'",
  "frame-ancestors 'none'",
].join("; ");

const config: NextConfig = {
  output: "standalone",
  poweredByHeader: false,
  async headers() {
    if (process.env.NODE_ENV !== "production") return [];
    return [
      {
        source: "/:path*",
        headers: [
          { key: "Content-Security-Policy", value: csp },
          { key: "Referrer-Policy", value: "no-referrer" },
          { key: "X-Content-Type-Options", value: "nosniff" },
          { key: "Permissions-Policy", value: "camera=(), microphone=(), geolocation=()" },
        ],
      },
    ];
  },
};

export default config;

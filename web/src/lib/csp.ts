import { SERVER } from "./server";

/**
 * The page's Content-Security-Policy, as a <meta> tag in production builds so
 * it travels with the static export wherever it is hosted. It is what makes
 * "photos never leave the device" checkable: the page may only talk to its own
 * origin and, when it lives elsewhere, the densify server it was built for.
 * densify-server sends the same policy as a header (crates/server/src/web.rs),
 * with `frame-ancestors`, which a <meta> policy can't carry.
 */
export function contentSecurityPolicy(): string {
  const server = SERVER ? new URL(SERVER).origin : "";
  const self = server ? `'self' ${server}` : "'self'";
  return [
    "default-src 'self'",
    "script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval'",
    "worker-src 'self' blob:",
    "style-src 'self' 'unsafe-inline'",
    `img-src ${self} blob: data:`,
    `connect-src ${self}`,
    // Server downloads land in a hidden frame, the ZIP through a form post.
    `frame-src ${self}`,
    `form-action ${self}`,
    "object-src 'none'",
    "base-uri 'self'",
  ].join("; ");
}

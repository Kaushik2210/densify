/**
 * A build for a static host with no densify server behind it, such as the
 * GitHub Pages demo: photos and Restore only. It never looks for a server, and
 * says what to use for video instead. Set `NEXT_PUBLIC_PHOTOS_ONLY=true`.
 */
export const PHOTOS_ONLY = process.env.NEXT_PUBLIC_PHOTOS_ONLY === "true";

/** Where this build's source lives. AGPL-3.0 asks a hosted copy to offer it. */
export const SOURCE = process.env.NEXT_PUBLIC_SOURCE_URL;

/**
 * The public photos-only site's address, with no trailing slash. Link previews
 * need absolute URLs, and the preview image shows this address, so only that
 * build sets it.
 */
export const SITE_URL = process.env.NEXT_PUBLIC_SITE_URL;

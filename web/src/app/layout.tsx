import type { Metadata, Viewport } from "next";
import { SiteHeader } from "@/components/SiteHeader";
import { contentSecurityPolicy } from "@/lib/csp";
import { PHOTOS_ONLY, SITE_URL, SOURCE } from "@/lib/site";
import "./globals.css";

export const metadata: Metadata = {
  title: PHOTOS_ONLY ? "densify — smaller photos, same content" : "densify — smaller photos and videos, same content",
  description: PHOTOS_ONLY
    ? "Open-source photo compressor. Photos become JPEG XL in your browser and are never uploaded. Every result is verified."
    : "Open-source media compressor. Photos are compressed to JPEG XL in your browser; video and phone media on a server you run. Every result is verified.",
};

const PREVIEW = {
  title: "densify: smaller photos, same content",
  description: "Shrink photos in your browser. Nothing is uploaded, and every result is checked. Free and open source.",
};
if (SITE_URL) {
  metadata.openGraph = {
    ...PREVIEW,
    type: "website",
    siteName: "densify",
    url: `${SITE_URL}/`,
    images: [
      {
        url: `${SITE_URL}/link-preview.jpg`,
        width: 1200,
        height: 627,
        alt: "A photo of colourful caps, original and compressed side by side: 503 kB became 62.6 kB",
      },
    ],
  };
  metadata.twitter = { ...PREVIEW, card: "summary_large_image", images: [`${SITE_URL}/link-preview.jpg`] };
}

export const viewport: Viewport = {
  width: "device-width",
  initialScale: 1,
  themeColor: [
    { media: "(prefers-color-scheme: light)", color: "#f5f5f2" },
    { media: "(prefers-color-scheme: dark)", color: "#0e1011" },
  ],
};

export default function RootLayout({ children }: { children: React.ReactNode }) {
  return (
    <html lang="en">
      {process.env.NODE_ENV === "production" && (
        <head>
          <meta httpEquiv="Content-Security-Policy" content={contentSecurityPolicy()} />
          <meta name="referrer" content="no-referrer" />
        </head>
      )}
      <body className="min-h-dvh antialiased">
        <a
          href="#main"
          className="sr-only focus:not-sr-only focus:fixed focus:top-3 focus:left-3 focus:z-50 focus:rounded-md focus:bg-surface focus:px-4 focus:py-2"
        >
          Skip to content
        </a>
        <div className="mx-auto flex min-h-dvh max-w-5xl flex-col px-4 sm:px-6">
          <SiteHeader />
          <main id="main" tabIndex={-1} className="flex-1 py-6 focus:outline-none">
            {children}
          </main>
          <footer className="flex flex-wrap justify-between gap-2 border-t border-border py-5 text-sm text-muted">
            <span>
              {SOURCE ? (
                <a href={SOURCE} className="underline hover:text-text">
                  Source code
                </a>
              ) : (
                "Open source"
              )}
              , AGPL-3.0. Every output is decoded and checked before you get it.
            </span>
            <span>
              Whole libraries: the <code className="font-mono">densify</code> CLI.
            </span>
          </footer>
        </div>
      </body>
    </html>
  );
}

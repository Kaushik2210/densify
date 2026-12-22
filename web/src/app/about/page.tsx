import type { Metadata } from "next";
import Link from "next/link";
import benchmarks from "@/content/benchmarks.json";
import { formatBytes, formatSaved } from "@/lib/format";
import { PHOTOS_ONLY } from "@/lib/site";

export const metadata: Metadata = {
  title: "How densify works — densify",
  description: "Exact and visual modes, what to expect from HEIC, Live Photos and Dolby Vision, the privacy model and benchmarks.",
};

interface Row {
  set: string;
  files: number;
  mode: string;
  before: number;
  after: number;
  quality: string;
  seconds: number;
}

const data = benchmarks as { measured: string | null; machine: string | null; corpus: string | null; rows: Row[] };

function Section({ id, title, children }: { id: string; title: string; children: React.ReactNode }) {
  return (
    <section aria-labelledby={id} className="space-y-3">
      <h2 id={id} className="text-lg font-semibold tracking-tight">
        {title}
      </h2>
      <div className="space-y-3 text-muted [&_strong]:font-medium [&_strong]:text-text">{children}</div>
    </section>
  );
}

export default function About() {
  return (
    <article className="max-w-prose space-y-10 leading-relaxed">
      <header className="space-y-2">
        <h1 className="text-2xl font-semibold tracking-tight">How densify works</h1>
        <p className="text-muted">
          densify makes photos and videos smaller and checks every result before you get it. Here is what it does, where it
          runs, and where the gains are small or the trade-offs real.
        </p>
      </header>

      <Section id="modes" title="Exact and visual">
        <p>
          <strong>Exact</strong> is lossless. A JPEG is repacked as JPEG XL, usually about a fifth smaller, and can be
          turned back into the very same file on the <Link href="/restore" className="text-accent underline">Restore</Link>{" "}
          page; densify rebuilds it once before handing you the result and compares BLAKE3 hashes. PNG, TIFF and other
          lossless formats become lossless JPEG XL with every pixel compared. Video is only repackaged: the streams are
          copied untouched, so the saving is just container overhead, often a few percent.
        </p>
        <p>
          <strong>Visual</strong> keeps what you can see, not every bit. Photos are encoded at a Butteraugli distance (1.0
          by default) and scored with SSIMULACRA2. At 1.0 photos typically score about 85: on that metric&apos;s scale,
          no difference an average viewer notices when the two are compared in place at 1:1. A score of 90 also passes
          a flicker test; a distance of 0.5 gets there, at a larger size. Video is encoded to AV1 with SVT-AV1, scene by
          scene, to a VMAF target (95 by default), and the whole result is measured again. Visually lossless is a claim
          about viewing, not about pixels: zoom far in on a flat sky and you may find differences.
        </p>
        <p>
          In both modes, if a result isn&apos;t smaller by at least the margin you set, or fails its check, you get the
          original back unchanged. Metadata is kept; GPS locations only go if you ask.
        </p>
      </Section>

      <Section id="heic" title="Why HEIC barely shrinks">
        <p>
          HEIC is already a modern codec (HEVC stills), so there is little left to take out. In visual mode, JPEG XL is
          sometimes 10–20% smaller and sometimes no smaller at all; densify only swaps a HEIC when it saves at least 10%,
          because HEIC opens in more places. Exact mode can&apos;t make a HEIC smaller without loss, so it leaves them as
          they are. Most of a phone&apos;s space goes to video anyway.
        </p>
      </Section>

      <Section id="phone" title="Live Photos, Motion Photos and Dolby Vision">
        <p>
          <strong>Live Photos</strong> are a still and a short video linked by an identifier. densify processes the two
          together and re-reads both results to check they still carry the same identifier. Whether a given version of
          Apple Photos pairs a JPEG XL still with its video on import varies, so try a few before you replace a library.
        </p>
        <p>
          <strong>Motion Photos</strong> (Google, Samsung) are a JPEG with a video appended. densify re-encodes the video
          inside and rewrites the offsets that point at it, or splits it into a photo and a video if you prefer.
        </p>
        <p>
          <strong>Dolby Vision</strong> carries per-scene metadata that re-encoding throws away, so densify leaves it alone
          by default. If you opt in, it re-encodes the HDR10, HLG or SDR base layer to AV1: you keep the picture, and lose
          Dolby Vision.
        </p>
      </Section>

      <Section id="privacy" title="What leaves your device">
        <p>
          <strong>Photos never do.</strong> JPEG, PNG and similar files are compressed by densify&apos;s Rust core compiled
          to WebAssembly, in a worker in this tab. The page&apos;s Content Security Policy only lets it connect to its own
          server, which you can check in your browser&apos;s developer tools.
        </p>
        <p>
          <strong>Video and phone media</strong> need tools a browser doesn&apos;t have (an AV1 encoder with VMAF, an HEVC
          decoder), so they go to a densify server, and only after you press Start.
          {PHOTOS_ONLY && " This site has no server, so it leaves them as they are."} There are no accounts and no analytics.
          A server deletes its copies once they expire (24 hours by default), 15 minutes after you download them, or when
          you clear the list. Run your own with <code className="font-mono text-text">docker compose up</code>, or skip the
          server entirely with the CLI.
        </p>
      </Section>

      <Section id="benchmarks" title="Benchmarks">
        {data.rows.length === 0 ? (
          <p>
            Not measured yet. The numbers will come from a fixed, public set of photos and videos, with the machine and
            command used, so you can run them yourself.
          </p>
        ) : (
          <>
            <p>
              Measured {data.measured} on {data.machine}, with {data.corpus}.
            </p>
            <div className="overflow-x-auto">
              <table className="w-full text-sm">
                <caption className="sr-only">Benchmark results</caption>
                <thead className="text-left text-xs">
                  <tr className="border-b border-border">
                    {["Set", "Mode", "Before", "After", "Saved", "Quality", "Time"].map((h) => (
                      <th key={h} scope="col" className="py-2 pr-3 font-medium">
                        {h}
                      </th>
                    ))}
                  </tr>
                </thead>
                <tbody className="tabular font-mono text-text">
                  {data.rows.map((r) => (
                    <tr key={`${r.set}-${r.mode}`} className="border-b border-border">
                      <th scope="row" className="py-2 pr-3 text-left font-sans font-normal">
                        {r.set} ({r.files})
                      </th>
                      <td className="py-2 pr-3 whitespace-nowrap">{r.mode}</td>
                      <td className="py-2 pr-3 whitespace-nowrap">{formatBytes(r.before)}</td>
                      <td className="py-2 pr-3 whitespace-nowrap">{formatBytes(r.after)}</td>
                      <td className="py-2 pr-3 whitespace-nowrap">{formatSaved(r.before, r.after)}</td>
                      <td className="min-w-48 py-2 pr-3">{r.quality}</td>
                      <td className="py-2 pr-3 whitespace-nowrap">{r.seconds.toFixed(1)} s</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </>
        )}
      </Section>
    </article>
  );
}

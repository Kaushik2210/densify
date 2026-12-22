import { Compressor } from "@/components/Compressor";
import { ShieldIcon } from "@/components/Icons";
import { PHOTOS_ONLY } from "@/lib/site";

export default function Home() {
  return (
    <>
      <div className="mb-6 flex flex-wrap items-start justify-between gap-x-8 gap-y-3">
        <h1 className="max-w-xl text-2xl font-semibold tracking-tight">
          {`Make ${PHOTOS_ONLY ? "photos" : "photos and videos"} smaller without changing what's in them`}
        </h1>
        <p className="flex max-w-sm items-start gap-2 rounded-lg border border-accent/40 bg-accent-soft px-3 py-2 text-sm">
          <ShieldIcon className="mt-0.5 size-4 shrink-0 text-accent" />
          <span>
            <span className="font-medium">Photos are processed locally and never uploaded.</span>{" "}
            {PHOTOS_ONLY
              ? "This site has no server to send them to."
              : "Video and phone media go to your densify server only when you press Start."}
          </span>
        </p>
      </div>
      <Compressor />
    </>
  );
}

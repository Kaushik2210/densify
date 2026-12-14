import { Compressor } from "@/components/Compressor";

export default function Home() {
  return (
    <div className="mx-auto flex min-h-dvh max-w-5xl flex-col px-4 sm:px-6">
      <header className="flex flex-wrap items-baseline justify-between gap-x-6 gap-y-1 border-b border-border py-5">
        <h1 className="font-mono text-xl font-semibold tracking-tight">
          densify<span className="text-accent">.</span>
        </h1>
        <p className="text-sm text-muted">
          <ShieldIcon /> Runs on your device. Nothing is uploaded.
        </p>
      </header>
      <main id="main" className="flex-1 py-6">
        <Compressor />
      </main>
      <footer className="flex flex-wrap justify-between gap-2 border-t border-border py-5 text-sm text-muted">
        <span>Open source, AGPL-3.0. Every output is decoded and checked before you get it.</span>
        <span>
          Large batches and video: the <code className="font-mono">densify</code> CLI.
        </span>
      </footer>
    </div>
  );
}

function ShieldIcon() {
  return (
    <svg
      aria-hidden="true"
      viewBox="0 0 24 24"
      className="mr-1 inline size-4 -translate-y-px text-accent"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <path d="M12 3 4 6v6c0 4.5 3.4 8.3 8 9 4.6-.7 8-4.5 8-9V6l-8-3z" />
      <path d="m9 12 2 2 4-4" />
    </svg>
  );
}

"use client";
import Link from "next/link";
import { usePathname } from "next/navigation";

const LINKS = [
  { href: "/", label: "Compress" },
  { href: "/restore", label: "Restore" },
  { href: "/about", label: "About" },
];

export function SiteHeader() {
  const path = usePathname();
  return (
    <header className="flex flex-wrap items-center justify-between gap-x-6 gap-y-2 border-b border-border py-3">
      <Link href="/" className="inline-flex min-h-11 items-center rounded font-mono text-xl font-semibold tracking-tight">
        densify<span className="text-accent">.</span>
      </Link>
      <nav aria-label="Main">
        <ul className="flex gap-1">
          {LINKS.map((l) => {
            const current = l.href === "/" ? path === "/" : path.startsWith(l.href);
            return (
              <li key={l.href}>
                <Link
                  href={l.href}
                  aria-current={current ? "page" : undefined}
                  className="inline-flex min-h-11 items-center rounded-md px-3 text-sm font-medium text-muted transition-colors hover:bg-surface-2 hover:text-text aria-[current=page]:bg-accent-soft aria-[current=page]:text-accent"
                >
                  {l.label}
                </Link>
              </li>
            );
          })}
        </ul>
      </nav>
    </header>
  );
}

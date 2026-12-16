"use client";
import type { CategoryRow, Where } from "@/lib/batch";
import { formatBytes, formatRange, formatSaved, formatSavedRange } from "@/lib/format";
import { CATEGORY_LABEL } from "@/lib/media";
import { Spinner } from "./Icons";

const WHERE: Record<Where, string> = { device: "this device", server: "densify server", none: "not processed" };

function whereText(w: Record<Where, number>): string {
  const used = (Object.keys(w) as Where[]).filter((k) => w[k] > 0);
  if (used.length === 1) return WHERE[used[0]];
  return used.map((k) => `${w[k]} ${k === "device" ? "here" : k === "server" ? "on the server" : "not processed"}`).join(", ");
}

type Sums = { files: number; bytes: number; low: number; high: number; pending: number };

// Files still being estimated count at their full size, so until they're
// done the figures are bounds.
function After({ r }: { r: Sums }) {
  if (r.pending === r.files) return <span className="font-normal text-muted">estimating…</span>;
  if (r.pending > 0) return <>at most {formatBytes(r.high)}</>;
  return <>{formatRange(r.low, r.high)}</>;
}

function Saving({ r }: { r: Sums }) {
  if (r.pending === r.files) return <span className="font-normal text-muted">–</span>;
  if (r.pending > 0) return <>≥ {formatSaved(r.bytes, r.high)}</>;
  return <>{formatSavedRange(r.bytes, r.low, r.high)}</>;
}

export interface Plan {
  device: number;
  server: number;
  none: number;
  uploadBytes: number;
  waiting: number;
  pending: number;
}

export function Analysis({
  rows,
  total,
  plan,
  detecting,
  serverHost,
  onStart,
  onClear,
}: {
  rows: CategoryRow[];
  total: Sums;
  plan: Plan;
  detecting: boolean;
  serverHost: string;
  onStart: () => void;
  onClear: () => void;
}) {
  const runnable = plan.device + plan.server;
  return (
    <section aria-labelledby="analysis-heading" className="space-y-3 rounded-xl border border-border bg-surface p-4 sm:p-5">
      <div>
        <h2 id="analysis-heading" className="text-base font-semibold">
          Before you start
        </h2>
        <p className="text-sm text-muted">
          Estimated from samples of your files. Nothing has been changed{plan.server > 0 ? " or uploaded" : ""} yet.
        </p>
      </div>

      <table className="w-full text-sm">
        <caption className="sr-only">Estimated savings by kind of file</caption>
        <thead className="text-left text-xs text-muted">
          <tr className="border-b border-border">
            <th scope="col" className="py-2 pr-3 font-medium">
              Kind
            </th>
            <th scope="col" className="hidden py-2 pr-3 text-right font-medium sm:table-cell">
              Files
            </th>
            <th scope="col" className="hidden py-2 pr-3 text-right font-medium sm:table-cell">
              Size
            </th>
            <th scope="col" className="py-2 pr-3 text-right font-medium">
              Estimated after
            </th>
            <th scope="col" className="py-2 text-right font-medium">
              Saving
            </th>
          </tr>
        </thead>
        <tbody className="tabular font-mono">
          {rows.map((r) => (
            <tr key={r.category} className="border-b border-border align-top">
              <th scope="row" className="py-2 pr-3 text-left font-sans font-normal">
                <span className="font-medium">{CATEGORY_LABEL[r.category]}</span>
                <span className="text-muted sm:hidden"> · {r.files}</span>
                <span className="block text-xs text-muted">{whereText(r.where)}</span>
              </th>
              <td className="hidden py-2 pr-3 text-right sm:table-cell">{r.files}</td>
              <td className="hidden py-2 pr-3 text-right sm:table-cell">{formatBytes(r.bytes)}</td>
              <td className="py-2 pr-3 text-right">
                {r.category === "jxl" ? <span className="text-muted">restored to JPEG</span> : <After r={r} />}
              </td>
              <td className="py-2 text-right">
                {r.category === "jxl" || r.where.none === r.files ? <span className="text-muted">–</span> : <Saving r={r} />}
              </td>
            </tr>
          ))}
        </tbody>
        {rows.length > 1 && total.files > 0 && (
          <tfoot className="tabular font-mono font-semibold">
            <tr>
              <th scope="row" className="py-2 pr-3 text-left font-sans">
                Total
                <span className="font-normal text-muted sm:hidden"> · {total.files}</span>
              </th>
              <td className="hidden py-2 pr-3 text-right sm:table-cell">{total.files}</td>
              <td className="hidden py-2 pr-3 text-right sm:table-cell">{formatBytes(total.bytes)}</td>
              <td className="py-2 pr-3 text-right">
                <After r={total} />
              </td>
              <td className="py-2 text-right text-accent">
                <Saving r={total} />
              </td>
            </tr>
          </tfoot>
        )}
      </table>

      <div className="flex flex-wrap items-center justify-between gap-3 pt-1">
        <div className="text-sm text-muted" aria-live="polite">
          {detecting || plan.pending > 0 ? (
            <span className="inline-flex items-center gap-2">
              <Spinner /> {detecting ? "Looking at your files…" : `Estimating ${plan.pending} more…`}
            </span>
          ) : null}
          {plan.server > 0 && (
            <p>
              Start uploads {formatBytes(plan.uploadBytes)} ({plan.server} {plan.server === 1 ? "file" : "files"}) to the densify
              server at <span className="font-mono">{serverHost}</span>.
            </p>
          )}
          {plan.none > 0 && (
            <p>
              {plan.none} {plan.none === 1 ? "file stays" : "files stay"} as {plan.none === 1 ? "it is" : "they are"}; the list
              says why.
            </p>
          )}
        </div>
        <div className="flex gap-2">
          <button
            type="button"
            onClick={onClear}
            className="min-h-11 cursor-pointer rounded-md border border-border-strong bg-surface px-4 text-sm font-medium hover:bg-surface-2"
          >
            Clear
          </button>
          <button
            type="button"
            onClick={onStart}
            disabled={detecting || runnable === 0}
            className="inline-flex min-h-11 cursor-pointer items-center gap-2 rounded-md bg-accent px-5 text-sm font-semibold text-accent-fg hover:bg-accent-hover disabled:cursor-not-allowed disabled:opacity-50"
          >
            Start{runnable > 0 ? ` (${runnable} ${runnable === 1 ? "file" : "files"})` : ""}
          </button>
        </div>
      </div>
    </section>
  );
}

"use client";
import { useState } from "react";

/** Clears the list, asking first when that would lose results. */
export function ClearButton({ unsaved, onClear, className }: { unsaved: number; onClear: () => void; className: string }) {
  const [asking, setAsking] = useState(false);
  const sure = asking && unsaved > 0;
  return (
    <button
      type="button"
      onClick={() => (unsaved > 0 && !sure ? setAsking(true) : onClear())}
      onBlur={() => setAsking(false)}
      className={`${className} ${sure ? "border-danger text-danger" : ""}`}
    >
      <span aria-live="polite">{sure ? `Clear ${unsaved} unsaved ${unsaved === 1 ? "result" : "results"}?` : "Clear list"}</span>
    </button>
  );
}

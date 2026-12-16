import { useEffect, useState } from "react";

/**
 * Move focus somewhere that exists after the next render: pressing Start or
 * Clear removes the button that had it, and focus would fall to the page.
 * `focusOn(selector)` focuses the first match once it is in the document.
 */
export function useFocusAfter(...deps: unknown[]) {
  const [target, setTarget] = useState<string | null>(null);
  useEffect(() => {
    if (!target) return;
    const el = document.querySelector<HTMLElement>(target);
    if (el) {
      el.focus();
      setTarget(null);
    }
  }, [target, ...deps]);
  return setTarget;
}

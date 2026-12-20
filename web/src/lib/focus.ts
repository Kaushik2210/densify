import { useCallback, useEffect, useRef } from "react";

/**
 * Move focus somewhere that exists after a render: pressing Start or Clear
 * removes the button that had it, and focus would fall to the page.
 * `focusOn(selector)` focuses the first match once it is in the document,
 * checking after every render until it is.
 */
export function useFocusAfter() {
  const target = useRef<string | null>(null);
  useEffect(() => {
    if (!target.current) return;
    const el = document.querySelector<HTMLElement>(target.current);
    if (el) {
      el.focus();
      target.current = null;
    }
  });
  return useCallback((selector: string) => {
    target.current = selector;
  }, []);
}

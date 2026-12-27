"use client";
// What a long run needs from the page: progress in the tab's title, for when
// another tab is in front, and a screen that stays on.
import { useEffect, useState } from "react";

const MARK = /^(\(\d+\/\d+\)|Done:) /;
const setMark = (mark: string) => {
  const title = document.title.replace(MARK, "");
  document.title = mark ? `${mark} ${title}` : title;
};

/** Show `(3/10)` in the tab's title during a run, then `Done:` until the tab is seen. */
export function useRunTitle(finished: number, total: number) {
  const running = finished < total;
  useEffect(() => {
    if (total === 0) return;
    if (running) {
      setMark(`(${finished}/${total})`);
      return () => setMark("");
    }
    if (document.visibilityState === "visible") return;
    setMark("Done:");
    const seen = () => document.visibilityState === "visible" && setMark("");
    document.addEventListener("visibilitychange", seen);
    return () => {
      document.removeEventListener("visibilitychange", seen);
      setMark("");
    };
  }, [finished, total, running]);
}

/** Keep the screen on while `on`, where the browser can: a sleeping computer stops the work. */
export function useScreenOn(on: boolean) {
  useEffect(() => {
    if (!on || !("wakeLock" in navigator)) return;
    let live = true;
    let lock: WakeLockSentinel | null = null;
    // The browser lets go of it whenever the tab is hidden.
    const hold = async () => {
      if (document.visibilityState !== "visible") return;
      try {
        const l = await navigator.wakeLock.request("screen");
        if (live) lock = l;
        else void l.release();
      } catch {
        // Refused, for instance on low battery: the run carries on without it.
      }
    };
    void hold();
    document.addEventListener("visibilitychange", hold);
    return () => {
      live = false;
      document.removeEventListener("visibilitychange", hold);
      void lock?.release();
    };
  }, [on]);
}

/** `performance.now()`, refreshed every few seconds while `on`. */
export function useNow(on: boolean): number {
  const [now, setNow] = useState(0);
  useEffect(() => {
    if (!on) return;
    const tick = () => setNow(performance.now());
    const first = setTimeout(tick);
    const timer = setInterval(tick, 5000);
    return () => {
      clearTimeout(first);
      clearInterval(timer);
    };
  }, [on]);
  return now;
}

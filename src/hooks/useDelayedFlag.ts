import { useEffect, useState } from "react";

/**
 * After flag becomes true it must persist for delay milliseconds before true is
 * returned; when it becomes false, false is returned immediately.
 * Used for "disable the whole page while writing": a very quick write (clicking
 * one checkbox cell) doesn't make all the page's buttons flash gray, and the
 * disabled state shows only when the write takes long. The real blocking still
 * looks at the raw flag / write lock; this only handles appearance.
 */
export function useDelayedFlag(flag: boolean, delay = 300): boolean {
  const [delayed, setDelayed] = useState(false);

  useEffect(() => {
    if (!flag) {
      setDelayed(false);
      return;
    }
    const timer = window.setTimeout(() => setDelayed(true), delay);
    return () => window.clearTimeout(timer);
  }, [flag, delay]);

  return flag && delayed;
}

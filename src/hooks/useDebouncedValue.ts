import { useState, useEffect } from "react";

/**
 * Returns a delayed value that updates only after there have been no new
 * changes for the given time.
 * Used for scenarios such as search input, to avoid firing a request on every
 * keystroke.
 */
export function useDebouncedValue<T>(value: T, delay: number): T {
  const [debouncedValue, setDebouncedValue] = useState<T>(value);

  useEffect(() => {
    const timer = setTimeout(() => setDebouncedValue(value), delay);
    return () => clearTimeout(timer);
  }, [value, delay]);

  return debouncedValue;
}

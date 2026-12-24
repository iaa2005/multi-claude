import { useCallback, useEffect, useRef } from "react";

/** Always points at the value of the most recent render; used by async callbacks to read the latest props / state. */
export function useLatestRef<T>(value: T) {
  const ref = useRef(value);
  useEffect(() => {
    ref.current = value;
  }, [value]);
  return ref;
}

/**
 * "Latest value + synchronous commit" for a controlled value: async callbacks
 * read the latest value through `ref`; `commit` writes the ref first and then
 * calls `onChange`, so an immediately following read doesn't have to wait for
 * re-rendering. `onChange` is also the latest one: stale values of other fields
 * in the parent component's callback closure won't be brought back by a late
 * commit.
 */
export function useCommittableRef<T>(value: T, onChange: (next: T) => void) {
  const ref = useLatestRef(value);
  const onChangeRef = useLatestRef(onChange);
  const commit = useCallback(
    (next: T) => {
      ref.current = next;
      onChangeRef.current(next);
    },
    [ref, onChangeRef],
  );
  return [ref, commit] as const;
}

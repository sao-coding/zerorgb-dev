import { useCallback, useEffect, useMemo, useRef } from "react";

export interface Debounced<A extends unknown[]> {
  (...a: A): void;
  /** Run the pending call immediately (no-op if none). */
  flush: () => void;
  /** Drop the pending call. */
  cancel: () => void;
}

/**
 * Debounce `fn` by `ms`. The pending call is flushed on unmount (the closure of the component that
 * scheduled it, so it still targets the right device) rather than being lost.
 */
export function useDebouncedCallback<A extends unknown[]>(fn: (...a: A) => void, ms: number): Debounced<A> {
  const fnRef = useRef(fn);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const pending = useRef<A | null>(null);
  useEffect(() => {
    fnRef.current = fn;
  });

  const cancel = useCallback(() => {
    clearTimeout(timer.current);
    pending.current = null;
  }, []);
  const flush = useCallback(() => {
    clearTimeout(timer.current);
    const a = pending.current;
    pending.current = null;
    if (a) fnRef.current(...a);
  }, []);
  useEffect(() => flush, [flush]);

  return useMemo(() => {
    const d = ((...a: A) => {
      pending.current = a;
      clearTimeout(timer.current);
      timer.current = setTimeout(flush, ms);
    }) as Debounced<A>;
    d.flush = flush;
    d.cancel = cancel;
    return d;
  }, [ms, flush, cancel]);
}

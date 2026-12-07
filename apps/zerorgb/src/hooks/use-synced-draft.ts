import { useCallback, useEffect, useRef, useState } from "react";

/**
 * Local editing state backed by a source of truth (the device snapshot in the store).
 *
 * - `draft` follows `source` whenever it changes and the user is not mid-edit.
 * - `edit()` applies a change optimistically and marks the editor busy; once `holdMs` of quiet
 *   passes the draft is reconciled back to the latest `source` (so failed/rejected writes revert).
 * - `edit(next, { settle: false })` keeps the draft until the next edit (used for incomplete input
 *   that was not sent, e.g. "media" chosen but no file yet).
 * - `enabled: false` disables syncing (editors with no backing state).
 */
export function useSyncedDraft<T>(source: T, opts: { holdMs?: number; enabled?: boolean } = {}) {
  const { holdMs = 500, enabled = true } = opts;
  const [draft, setDraft] = useState<T>(source);
  const sourceRef = useRef(source);
  const busyUntil = useRef(0);
  const unsettled = useRef(false);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  sourceRef.current = source;
  const sig = JSON.stringify(source);

  const reconcile = useCallback(() => {
    if (unsettled.current) return;
    const wait = busyUntil.current - Date.now();
    clearTimeout(timer.current);
    if (wait > 0) {
      timer.current = setTimeout(reconcile, wait);
      return;
    }
    setDraft(sourceRef.current);
  }, []);

  useEffect(() => {
    if (enabled) reconcile();
  }, [sig, enabled, reconcile]);
  useEffect(() => () => clearTimeout(timer.current), []);

  const edit = useCallback(
    (next: T, o: { settle?: boolean } = {}) => {
      setDraft(next);
      unsettled.current = o.settle === false;
      busyUntil.current = Date.now() + holdMs;
      if (enabled) {
        clearTimeout(timer.current);
        timer.current = setTimeout(reconcile, holdMs);
      }
    },
    [holdMs, enabled, reconcile],
  );

  return [draft, edit] as const;
}

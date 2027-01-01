import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { showLocalizedErrorToast } from './desktop-toasts';

let waiting = 0;
/** An open was asked for whose host has not mounted yet. */
export const openIsWaiting = (): boolean => waiting > 0;

/** Replay the latest open once the deferred host has mounted. A failed import
 *  reports its error without taking down the surrounding surface. */
export function useDeferredOpen<Handle>(load: () => Promise<unknown>, active = true) {
  const ref = useRef<Handle>(null);
  const [requested, setRequested] = useState<{ open(handle: Handle): void } | null>(null);
  useLayoutEffect(() => {
    if (!requested) return undefined;
    waiting += 1;
    return () => {
      waiting -= 1;
    };
  }, [requested]);
  useEffect(() => {
    if (!requested) return;
    if (!active) setRequested(null);
    else if (ref.current) {
      requested.open(ref.current);
      setRequested(null);
    }
  });
  const request = (open: (handle: Handle) => void) => {
    if (!active) return;
    if (ref.current) {
      open(ref.current);
      return;
    }
    setRequested({ open });
    load().catch((error: unknown) => {
      setRequested(null);
      showLocalizedErrorToast(error);
    });
  };
  return { ref, request };
}

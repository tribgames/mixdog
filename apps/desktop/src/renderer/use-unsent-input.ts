import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { holdsUnsentInput, reloadLosesInput } from './unsent-input';

const LOSS_CHECK_MS = 1000;

/** Counts this mounted part's input as unsent whenever `holds()`, read when asked (refs included), answers so. */
export function useUnsentInput(holds: () => boolean): void {
  const latest = useRef(holds);
  latest.current = holds;
  useLayoutEffect(() => holdsUnsentInput(() => latest.current()), []);
}

/** Whether a reload would lose input, followed while `watching`. Its parts only answer when asked, so it asks again. */
export function useReloadLosesInput(watching: boolean): boolean {
  const [loses, setLoses] = useState(true);
  useEffect(() => {
    if (!watching) return undefined;
    const ask = (): void => setLoses(reloadLosesInput());
    ask();
    const timer = window.setInterval(ask, LOSS_CHECK_MS);
    return () => window.clearInterval(timer);
  }, [watching]);
  return loses;
}

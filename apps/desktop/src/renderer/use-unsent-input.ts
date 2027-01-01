import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { followUnsentInput, holdsUnsentInput, reloadLosesInput } from './unsent-input';

const LOSS_CHECK_MS = 1000;

/** Counts this mounted part's input as unsent whenever `holds()`, read when asked (refs included), answers so. */
export function useUnsentInput(holds: () => boolean): void {
  const latest = useRef(holds);
  latest.current = holds;
  useLayoutEffect(() => holdsUnsentInput(() => latest.current()), []);
}

/** Whether a reload would lose input, followed while `watching`: asked again once the page has changed. */
export function useReloadLosesInput(watching: boolean): boolean {
  const [loses, setLoses] = useState(true);
  useEffect(() => {
    if (!watching) return undefined;
    const ask = (): void => setLoses(reloadLosesInput());
    ask();
    return followUnsentInput(ask, LOSS_CHECK_MS);
  }, [watching]);
  return loses;
}

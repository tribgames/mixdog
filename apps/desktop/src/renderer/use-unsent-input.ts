import { useLayoutEffect, useRef } from 'react';
import { holdsUnsentInput } from './unsent-input';

/** Counts this mounted part's input as unsent whenever `holds()`, read when asked (refs included), answers so. */
export function useUnsentInput(holds: () => boolean): void {
  const latest = useRef(holds);
  latest.current = holds;
  useLayoutEffect(() => holdsUnsentInput(() => latest.current()), []);
}

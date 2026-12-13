import { useCallback, useEffect, useRef } from 'react';

/** What is started before the session's lane lands (a send, a goal) waits for the landing and then runs with that
 *  session's own state; it is dropped when the composer leaves the session first or its lane cannot be read. */
export function useLaneLanding(
  held: boolean,
  laneUnavailable: boolean,
  identityScope: string,
  activeIdentityScope: { current: string }
) {
  const heldRef = useRef(held);
  heldRef.current = held;
  const laneUnavailableRef = useRef(laneUnavailable);
  laneUnavailableRef.current = laneUnavailable;
  const landings = useRef<Array<{ scope: string; settle(landed: boolean): void }>>([]);
  const afterLanding = useCallback((): Promise<boolean> => {
    if (!heldRef.current) return Promise.resolve(true);
    if (laneUnavailableRef.current) return Promise.resolve(false);
    return new Promise((settle) => landings.current.push({ scope: activeIdentityScope.current, settle }));
  }, [activeIdentityScope]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: identityScope settles what waits for a session the composer left; the body reads it through the ref
  useEffect(() => {
    const scope = activeIdentityScope.current;
    const waiting = held && !laneUnavailable;
    const settled = landings.current.filter((entry) => !waiting || entry.scope !== scope);
    if (!settled.length) return;
    landings.current = landings.current.filter((entry) => !settled.includes(entry));
    for (const entry of settled) entry.settle(!held && entry.scope === scope);
  }, [held, laneUnavailable, identityScope, activeIdentityScope]);
  const isHeld = useCallback(() => heldRef.current, []);
  return { isHeld, afterLanding };
}

import { useLayoutEffect } from 'react';
import { type IslandTabState, useSharedIslandTabs } from '../composer-island-state';

/** What opens the context details of a composer's conversation, by the tabs that composer shares: the ring is given it and
 *  the panel over the island presses it. */
const openers = new WeakMap<IslandTabState[1], () => void>();

export function useOffersContextDetails(open: (() => void) | undefined): void {
  const composer = useSharedIslandTabs()?.[1];
  useLayoutEffect(() => {
    if (!composer || !open) return undefined;
    openers.set(composer, open);
    return () => {
      if (openers.get(composer) === open) openers.delete(composer);
    };
  }, [composer, open]);
}

export function useOpenContextDetails(): () => void {
  const composer = useSharedIslandTabs()?.[1];
  return () => (composer ? openers.get(composer) : undefined)?.();
}

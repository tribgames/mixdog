// The find bar of the conversation a pane shows, for the pane's strip (the phone's search toggle).
import { useSyncExternalStore } from 'react';

interface PaneFind {
  open: boolean;
  toggle(): void;
}

const panes = new Map<string, PaneFind>();
const listeners = new Set<() => void>();
const changed = (): void => {
  for (const listener of [...listeners]) listener();
};
const subscribe = (listener: () => void): (() => void) => {
  listeners.add(listener);
  return () => void listeners.delete(listener);
};

/** The conversation on screen in `pane` offers its find bar; the returned function withdraws it. */
export function offerConversationFind(pane: string, find: PaneFind): () => void {
  panes.set(pane, find);
  changed();
  return () => {
    if (panes.get(pane) !== find) return;
    panes.delete(pane);
    changed();
  };
}

const NONE = { available: false, open: false, toggle: () => undefined };

/** The find bar `pane`'s conversation offers: whether there is one, whether it is open, and its toggle. */
export function usePaneConversationFind(pane: string): { available: boolean; open: boolean; toggle(): void } {
  const state = useSyncExternalStore(subscribe, () => {
    const find = pane ? panes.get(pane) : undefined;
    return find ? (find.open ? 'open' : 'closed') : '';
  });
  if (!state) return NONE;
  return { available: true, open: state === 'open', toggle: () => panes.get(pane)?.toggle() };
}

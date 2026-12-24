import { createContext, type ReactNode, useCallback, useContext, useMemo, useState, useSyncExternalStore } from 'react';
import { createPortal } from 'react-dom';
import {
  type Capsule,
  type ComposerLayout,
  getComposerLayout,
  isElement,
  type Place,
  separatorKind,
  subscribeComposerLayout,
} from './composer-layout';
import { subscribeComposerStyle } from './composer-style-preference';
import { type ComposerSurface, type ComposerView, composerView, isPinned } from './composer-surface-layout';
import { useConnectionLink } from './connection-link-store';

/** Until a layout is stored it is the one the earlier style names, so that one is followed too. */
function subscribeLayout(listener: () => void): () => void {
  const stops = [subscribeComposerLayout(listener), subscribeComposerStyle(listener)];
  return () => {
    for (const stop of stops) stop();
  };
}

/** This device's layout around the composer. */
export function useComposerLayout(): ComposerLayout {
  return useSyncExternalStore(subscribeLayout, getComposerLayout, getComposerLayout);
}

/** The layout as this conversation's composer draws it; the same object until what decides it changes. */
export function useComposerView(surface: ComposerSurface): ComposerView {
  const layout = useComposerLayout();
  const serverAccount = useConnectionLink()?.modelLogin === 'server';
  const { draft, chat, lineBesidePanel, islandBesidePanel, branchPicker, quotaResume } = surface;
  return useMemo(
    () =>
      composerView(layout, {
        draft,
        chat,
        lineBesidePanel,
        islandBesidePanel,
        branchPicker,
        quotaResume,
        serverAccount,
      }),
    [layout, draft, chat, lineBesidePanel, islandBesidePanel, branchPicker, quotaResume, serverAccount]
  );
}

/** Where the elements stand that another part of the composer draws: the island's segments in the line below, say, or the
 *  model in the island. The zone leaves an empty item for each; whoever draws the element portals it in. */
interface ItemSlots {
  hold(id: string, item: HTMLElement): () => void;
  itemOf(id: string): HTMLElement | null;
  subscribe(listener: () => void): () => void;
}

function createItemSlots(): ItemSlots {
  const items = new Map<string, HTMLElement>();
  const listeners = new Set<() => void>();
  const tell = () => {
    for (const listener of [...listeners]) listener();
  };
  return {
    hold(id, item) {
      items.set(id, item);
      tell();
      return () => {
        if (items.get(id) !== item) return;
        items.delete(id);
        tell();
      };
    },
    itemOf: (id) => items.get(id) ?? null,
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
}

const ItemSlotsContext = createContext<ItemSlots | null>(null);

/** Around everything one composer draws. */
export function ComposerItemSlots({ children }: { children: ReactNode }) {
  const [slots] = useState(createItemSlots);
  return <ItemSlotsContext.Provider value={slots}>{children}</ItemSlotsContext.Provider>;
}

/** An element where its zone's owner does not draw it itself; nothing is mounted while no zone holds it. */
export function ItemElsewhere({ id, children }: { id: string; children: ReactNode }) {
  const slots = useContext(ItemSlotsContext);
  const subscribe = useCallback((listener: () => void) => slots?.subscribe(listener) ?? (() => {}), [slots]);
  const item = useSyncExternalStore(subscribe, () => slots?.itemOf(id) ?? null);
  return item && createPortal(children, item);
}

function ItemSlot({ id }: { id: string }) {
  const slots = useContext(ItemSlotsContext);
  const hold = useCallback((item: HTMLElement | null) => (item ? slots?.hold(id, item) : undefined), [slots, id]);
  return <span ref={hold} className="composer-item" data-item={id} />;
}

/** What an owner draws for an element; undefined for one that is not its own. */
export type ItemNodes = (id: string, place: Place) => ReactNode | undefined;

/** The items of a capsule in its order, separators included: composer-zone-fit.ts tells which of them show. */
export function CapsuleItems({ capsule, place, nodeOf }: { capsule: Capsule; place: Place; nodeOf: ItemNodes }) {
  return capsule.map((id) => {
    const kind = separatorKind(id);
    if (kind) {
      return (
        <span key={id} className="composer-separator" data-item={id} data-kind={kind} aria-hidden="true">
          {kind === 'dot' && '·'}
        </span>
      );
    }
    // An element of a later version keeps its place and is not drawn.
    if (!isElement(id) && !isPinned(id)) return null;
    const node = nodeOf(id, place);
    if (node === undefined) return <ItemSlot key={id} id={id} />;
    return (
      <span key={id} className="composer-item" data-item={id}>
        {node}
      </span>
    );
  });
}

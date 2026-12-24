import {
  createContext,
  Fragment,
  type ReactNode,
  useCallback,
  useContext,
  useMemo,
  useState,
  useSyncExternalStore,
} from 'react';
import { createPortal } from 'react-dom';
import {
  type Capsule,
  type ComposerLayout,
  getComposerLayout,
  isElement,
  type LayoutScene,
  type Place,
  separatorKind,
  subscribeComposerLayout,
  type Zone,
  ZONES,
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

/** This device's layout around the composer of a conversation, or of a new task. */
export function useComposerLayout(scene: LayoutScene): ComposerLayout {
  const read = () => getComposerLayout(scene);
  return useSyncExternalStore(subscribeLayout, read, read);
}

/** The layout as this composer draws it; the same object until what decides it changes. */
export function useComposerView(surface: ComposerSurface): ComposerView {
  const layout = useComposerLayout(surface.draft ? 'new-task' : 'conversation');
  const serverAccount = useConnectionLink()?.modelLogin === 'server';
  const { draft, chat, room, lineBesidePanel, islandBesidePanel, branchPicker, quotaResume } = surface;
  return useMemo(
    () =>
      composerView(layout, {
        draft,
        chat,
        room,
        lineBesidePanel,
        islandBesidePanel,
        branchPicker,
        quotaResume,
        serverAccount,
      }),
    [layout, draft, chat, room, lineBesidePanel, islandBesidePanel, branchPicker, quotaResume, serverAccount]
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

export function Separator({ id }: { id: string }) {
  const kind = separatorKind(id);
  return (
    <span className="composer-separator" data-item={id} data-kind={kind} aria-hidden="true">
      {kind === 'dot' && '·'}
    </span>
  );
}

function ZoneItem({ id, place, nodeOf }: { id: string; place: Place; nodeOf: ItemNodes }) {
  if (separatorKind(id)) return <Separator id={id} />;
  // An element of a later version keeps its place and is not drawn.
  if (!isElement(id) && !isPinned(id)) return null;
  const node = nodeOf(id, place);
  if (node === undefined) return <ItemSlot id={id} />;
  return (
    <span className="composer-item" data-item={id}>
      {node}
    </span>
  );
}

/** The places of a zone in the markup composer-zone-fit.ts and 15-composer-zones.css know: the island's capsules apart,
 *  what a row holds as one. The fit tells which items show. `around` puts something about an item: the settings page's
 *  handles. */
export function ZonePlaces({
  zone,
  layout,
  nodeOf,
  around = (_id, item) => item,
}: {
  zone: Zone;
  layout: ComposerLayout;
  nodeOf: ItemNodes;
  around?(id: string, item: ReactNode): ReactNode;
}) {
  return ZONES[zone].map((place) => {
    const items = (capsule: Capsule) =>
      capsule.map((id) => (
        <Fragment key={id}>{around(id, <ZoneItem id={id} place={place} nodeOf={nodeOf} />)}</Fragment>
      ));
    if (zone !== 'island') {
      return (
        <div key={place} className="composer-place" data-place={place} data-capsule="">
          {items(layout.places[place].flat())}
        </div>
      );
    }
    return (
      <div key={place} className="composer-place" data-place={place}>
        {layout.places[place].map((capsule, index) => (
          // biome-ignore lint/suspicious/noArrayIndexKey: a capsule is told by its turn alone, and one that gains or loses an element keeps the others mounted
          <div key={index} className="composer-island-capsule" data-capsule="">
            {items(capsule)}
          </div>
        ))}
      </div>
    );
  });
}

/** Both forms of an element stand in the zone, so its fit reads either: the words, and the icon with its figure. */
export function ZoneForms({ form }: { form(compact: boolean): ReactNode }) {
  return (
    <>
      <span className="composer-words">{form(false)}</span>
      <span className="composer-figures">{form(true)}</span>
    </>
  );
}

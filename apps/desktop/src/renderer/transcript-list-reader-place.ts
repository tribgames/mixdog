// Where the reader of a session is in a pane, kept apart from the rows that show it: the list that shows the session
// tells it as the reader moves and when it leaves, and the same list coming back on screen puts the reader back there
// before it is presented. A session entered anew follows its end and lets go of the place (`useSessionEntry`).
import {
  createContext,
  createElement,
  type MutableRefObject,
  type ReactNode,
  useCallback,
  useContext,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useSyncExternalStore,
} from 'react';
import { historyPositionOf } from '../../../../packages/protocol-client/src/rows.ts';
import { usePaneKey } from './pane-key-context';
import { useSurfaceActive } from './surface-activity';
import { transcriptDockInset } from './transcript-list-dock-inset';
import type { TranscriptRowModel } from './transcript-rows';

/** A reader off the end: the stored record the row at the top of its view shows, and where that row stood. A reader
 *  who follows the end has none. */
export interface ReaderPlace {
  /** The record's position in the session's history: the row's identity whatever rows are held. */
  readonly position: string;
  /** The row's key in the list that told the place. */
  readonly key?: string;
  /** The row's top from the viewport's scroll origin, in pixels: negative for a row that begins above the view, and
   *  then how far into the row the view begins. 'center': the row is put mid-view (a record opened from outside). */
  readonly top: number | 'center';
  /** The record the row under it shows: where the reader is put when the place's own record is no longer held. */
  readonly next?: string;
  /** The row's measured height and the viewport's width and height when the place was told: a list of another width
   *  or text size shows the row at another height, and the place is the row's top either way. */
  readonly size?: number;
  readonly viewport?: { readonly width: number; readonly height: number };
}

interface Kept {
  place: ReaderPlace;
  /** Told from outside the list that shows it (a list that left, a jump): the list that shows the session puts the
   *  reader there, and tells nothing of its own until it has. */
  pending: boolean;
}

/** By pane, then by session. An entry lives while its pane holds a tab of the session (`keepReaderPlaces`). */
const places = new Map<string, Map<string, Kept>>();
const listeners = new Set<() => void>();
let version = 0;
const changed = (): void => {
  version += 1;
  for (const listener of [...listeners]) listener();
};
const subscribe = (listener: () => void): (() => void) => {
  listeners.add(listener);
  return () => void listeners.delete(listener);
};
const readVersion = (): number => version;

/** The sessions each pane holds a tab of, as last told (null until the panes told any): the generation of places a
 *  save must belong to. */
let tabsNow: ReadonlyMap<string, ReadonlySet<string>> | null = null;

/** The reader places of conversations outside the panes' tabs (a dock's sub-agent panel), by their scope's key: the
 *  session each shows while it is mounted. */
const scopes = new Map<string, string>();
const scopeHolds = (pane: string, session: string): boolean => scopes.get(pane) === session;

const kept = (pane: string, session: string): Kept | undefined => places.get(pane)?.get(session);
function keep(pane: string, session: string, entry: Kept | null): void {
  // A surface outside the panes and any reader scope has no place to come back to.
  if (!pane || !session) return;
  // A save for a place its pane let go (the tab was closed) arrives late: it is dropped.
  if (entry && tabsNow && !tabsNow.get(pane)?.has(session) && !scopeHolds(pane, session)) return;
  let ofPane = places.get(pane);
  if (!entry) {
    ofPane?.delete(session);
    if (ofPane?.size === 0) places.delete(pane);
    return;
  }
  if (!ofPane) {
    ofPane = new Map();
    places.set(pane, ofPane);
  }
  ofPane.set(session, entry);
}

/** Where the pane's reader of the session is; null for one who follows the end. */
export function readerPlace(pane: string, session: string): ReaderPlace | null {
  return kept(pane, session)?.place ?? null;
}

/** The place the list that shows the session has yet to put its reader at. */
export function pendingReaderPlace(pane: string, session: string): ReaderPlace | null {
  const entry = kept(pane, session);
  return entry?.pending ? entry.place : null;
}

/** Opens the pane's view of the session at a record: the rows around it are read if they are not held, and the reader
 *  is put on its row. */
export function openReaderPlace(pane: string, session: string, place: ReaderPlace): void {
  keep(pane, session, { place, pending: true });
  changed();
}

/** The record the place names is no longer in the history: the reader is at the end. */
export function voidReaderPlace(pane: string, session: string): void {
  if (!kept(pane, session)) return;
  keep(pane, session, null);
  changed();
}

/** The places kept are those of the sessions each pane holds a tab of; every other one is let go. */
export function keepReaderPlaces(tabs: ReadonlyMap<string, ReadonlySet<string>>): void {
  tabsNow = tabs;
  for (const [pane, ofPane] of places) {
    const sessions = tabs.get(pane);
    for (const session of [...ofPane.keys()]) {
      if (!sessions?.has(session) && !scopeHolds(pane, session)) ofPane.delete(session);
    }
    if (ofPane.size === 0) places.delete(pane);
  }
}

/** A conversation outside the panes' tabs reads its places under its scope's key instead of its pane's. */
const ReaderPlaceScopeContext = createContext('');

/** The key a conversation's reader places are kept under: its reader scope's, else its pane's. */
export function useReaderPane(): string {
  const scope = useContext(ReaderPlaceScopeContext);
  const pane = usePaneKey();
  return scope || pane;
}

/** Lets go of the place a reader scope holds (its find closed, its panel hidden); a pane's places are kept. */
export function releaseReaderScope(pane: string): void {
  if (scopes.has(pane) && places.delete(pane)) changed();
}

/** Gives the conversation of `session` below it a place to be opened at (a dock's sub-agent panel, which is no tab of
 *  any pane), so its find opens matches as a pane's does. The scope keeps no place of its reader's own: covered and
 *  shown again, its mounted list stands where the reader left it, as it always has. */
export function ReaderPlaceScope({
  session,
  shown,
  children,
}: {
  session: string;
  shown: boolean;
  children: ReactNode;
}): ReactNode {
  const scope = `reader-scope:${useId()}`;
  useLayoutEffect(() => {
    scopes.set(scope, session);
    return () => {
      scopes.delete(scope);
      if (places.delete(scope)) changed();
    };
  }, [scope, session]);
  // After the list below let go of its view (its layout effects run first).
  useLayoutEffect(() => {
    if (!shown) releaseReaderScope(scope);
  }, [scope, shown]);
  return createElement(ReaderPlaceScopeContext.Provider, { value: scope }, children);
}

export function readerPlaceCount(): number {
  let count = 0;
  for (const ofPane of places.values()) count += ofPane.size;
  return count;
}

/** Whether a pane holds a tab of `session` (a reader may come back to it); null until the panes told their tabs. */
export function sessionHasTab(session: string): boolean | null {
  if (!tabsNow) return null;
  for (const sessions of tabsNow.values()) if (sessions.has(session)) return true;
  return false;
}

/** The conversation of a pane comes to show `session`: it enters it at its end, so the place a list of the session left
 *  in the pane is let go in the render that enters it, before anything below reads it. */
export function useSessionEntry(session: string): void {
  const pane = useReaderPane();
  const entered = useRef<string | null>(null);
  if (entered.current === session) return;
  entered.current = session;
  keep(pane, session, null);
}

/** Re-renders the caller when a place is opened or voided from outside its list. */
export function useReaderPlaceVersion(): number {
  return useSyncExternalStore(subscribe, readVersion, readVersion);
}

function itemsOf(row: TranscriptRowModel) {
  if ('items' in row) return row.items;
  return 'item' in row && row.item ? [row.item] : [];
}

/** The stored record `row` shows first. */
function rowPosition(row: TranscriptRowModel | undefined): string | undefined {
  if (!row) return undefined;
  for (const item of itemsOf(row)) {
    const position = historyPositionOf(item);
    if (position !== undefined) return position;
  }
  return undefined;
}

/** Whether `row` shows the record at `position`. */
function rowShowsPosition(row: TranscriptRowModel, position: string): boolean {
  return itemsOf(row).some(
    (item) => historyPositionOf(item) === position || historyPositionOf(item, 'after') === position
  );
}

/** The row of `rows` the place names: by its key when that row still shows the record, else by the record, else the
 *  row of the record under it. */
export function rowOfPlace(rows: readonly TranscriptRowModel[], place: ReaderPlace): number {
  if (place.key !== undefined) {
    const byKey = rows.findIndex((row) => row.key === place.key);
    if (byKey >= 0 && rowShowsPosition(rows[byKey] as TranscriptRowModel, place.position)) return byKey;
  }
  const own = rows.findIndex((row) => rowShowsPosition(row, place.position));
  if (own >= 0 || place.next === undefined) return own;
  const next = place.next;
  return rows.findIndex((row) => rowShowsPosition(row, next));
}

/** The rows in a reader's view, by index, for each mounted list's viewport. */
const views = new WeakMap<Element, () => { from: number; to: number } | null>();

/** The first and last rows in the reader's view of the list in `viewport`, from where it is scrolled to now (the rows
 *  it draws follow a frame later). */
export function readerRows(viewport: Element): { from: number; to: number } | null {
  return views.get(viewport)?.() ?? null;
}

/** The row each list put its reader on, by the list's virtualizer: the place names that row's top. */
const placedRows = new WeakMap<object, unknown>();

/** The list of `instance` put its reader on the row `key`. */
export function noteReaderPlaced(instance: object, key: unknown): void {
  placedRows.set(instance, key);
}

/** Whether `item` is the row the list put its reader on and still crosses the top of the view at `top`: its size
 *  settling (a body that was not ready when the reader was put there) then moves what is under it, never its top.
 *  Once the reader has moved off the row it is a row like any other. */
export function holdsReaderTop(
  instance: object,
  item: { key: unknown; start: number; end: number },
  top: number
): boolean {
  if (placedRows.get(instance) !== item.key) return false;
  if (item.start <= top && item.end > top) return true;
  placedRows.delete(instance);
  return false;
}

export interface FlowReaderHost {
  isFollowing(): boolean;
  getViewportHeight(): number;
  getScrollInset(): number;
  getTotalExtent(): number;
  getRowStart(index: number): number;
  getRowSize(index: number): number;
  findRowEndingAfter(y: number): number;
  /** Places the reader on `index` at viewport-relative `top` (or `'center'` within the
   *  dock-visible viewport), returning the resolved numeric `top` once mounted and landed,
   *  or `null` when the row must be mounted first. */
  landReaderPlace(index: number, key: unknown, top: number | 'center'): number | null;
}

/** Normal-Flow reader-place integration: zero render-phase scroll mutations.
 *  Reports the top visible stored record on scroll/unmount, and resolves any
 *  pending `ReaderPlace` in layout effects once the viewport is laid out. */
export function useFlowReaderPlace({
  sessionKey,
  viewport,
  rowsRef,
  hostRef,
  deviation,
  syncDockInset,
}: {
  sessionKey: string;
  viewport: { readonly current: HTMLDivElement | null };
  rowsRef: MutableRefObject<readonly TranscriptRowModel[]>;
  hostRef: MutableRefObject<FlowReaderHost>;
  deviation: { amount(): number };
  syncDockInset: () => boolean;
}): { pendingIndex: number; pendingPlace: ReaderPlace | null; landPendingPlace: () => boolean } {
  const pane = useReaderPane();
  const active = useSurfaceActive();
  useReaderPlaceVersion();
  const pendingPlace = active ? pendingReaderPlace(pane, sessionKey) : null;
  const pendingIndex = pendingPlace ? rowOfPlace(rowsRef.current, pendingPlace) : -1;

  const attachedRef = useRef<{
    element: HTMLDivElement;
    pane: string;
    sessionKey: string;
    release(): void;
  } | null>(null);
  const ensureAttached = () => {
    const element = viewport.current;
    if (!active || !element) {
      attachedRef.current?.release();
      attachedRef.current = null;
      return;
    }
    if (
      attachedRef.current?.element === element &&
      attachedRef.current.pane === pane &&
      attachedRef.current.sessionKey === sessionKey
    ) {
      return;
    }
    attachedRef.current?.release();
    const reading = (): number => (element.isConnected ? element.scrollTop + deviation.amount() : 0);
    const inView = (): { from: number; to: number; top: number } | null => {
      const host = hostRef.current;
      const count = rowsRef.current.length;
      if (count === 0) return null;
      const vh = host.getViewportHeight() || element.clientHeight;
      const inset = host.getScrollInset();
      const top = host.isFollowing() ? Math.max(0, inset + host.getTotalExtent() - vh) : reading();
      const visibleTop = Math.max(0, top - inset);
      const low = host.findRowEndingAfter(visibleTop);
      if (low < 0) return null;
      const bottom = visibleTop + Math.max(0, vh - transcriptDockInset(element));
      let to = low;
      while (to + 1 < count && host.getRowStart(to + 1) < bottom) to += 1;
      return { from: low, to, top };
    };
    const capture = (): ReaderPlace | null | undefined => {
      const host = hostRef.current;
      if (host.isFollowing()) return null;
      const view = inView();
      if (!view) return undefined;
      const rows = rowsRef.current;
      let at = -1;
      for (let index = view.from; index < rows.length && at < 0; index += 1) if (rowPosition(rows[index])) at = index;
      for (let index = view.from - 1; index >= 0 && at < 0; index -= 1) if (rowPosition(rows[index])) at = index;
      const row = rows[at];
      const position = rowPosition(row);
      if (!row || position === undefined) return undefined;
      let next: string | undefined;
      for (let index = at + 1; index < rows.length && next === undefined; index += 1) {
        const under = rowPosition(rows[index]);
        if (under !== position) next = under;
      }
      const start = host.getRowStart(at);
      const size = host.getRowSize(at);
      return {
        position,
        key: String(row.key),
        top: start - view.top,
        ...(next !== undefined ? { next } : {}),
        size,
        viewport: { width: element.clientWidth, height: host.getViewportHeight() || element.clientHeight },
      };
    };
    const tell = (pending: boolean): void => {
      // A reader scope's list keeps no place of its own: only a place opened in it (a find's match) is held.
      if (scopes.has(pane) || kept(pane, sessionKey)?.pending) return;
      const place = capture();
      if (place === undefined) return;
      keep(pane, sessionKey, place ? { place, pending } : null);
    };
    const onScroll = (): void => tell(false);
    element.addEventListener('scroll', onScroll, { passive: true });
    views.set(element, inView);
    attachedRef.current = {
      element,
      pane,
      sessionKey,
      release: () => {
        element.removeEventListener('scroll', onScroll);
        views.delete(element);
        tell(true);
      },
    };
  };
  useLayoutEffect(ensureAttached);
  useEffect(ensureAttached);
  useLayoutEffect(
    () => () => {
      attachedRef.current?.release();
      attachedRef.current = null;
    },
    []
  );

  const landPendingPlace = useCallback((): boolean => {
    if (!active) return false;
    const place = pendingReaderPlace(pane, sessionKey);
    if (!place) return false;
    const element = viewport.current;
    const host = hostRef.current;
    const vh = host.getViewportHeight() || (element?.clientHeight ?? 0);
    if (host.isFollowing() || vh <= 0) return false;
    const rows = rowsRef.current;
    const index = rowOfPlace(rows, place);
    const row = rows[index];
    if (!row) return false;
    syncDockInset();
    const landedTop = host.landReaderPlace(index, row.key, place.top);
    if (landedTop !== null) {
      noteReaderPlaced(hostRef, row.key);
      keep(pane, sessionKey, { place: { ...place, key: String(row.key), top: landedTop }, pending: false });
      return true;
    }
    keep(pane, sessionKey, { place: { ...place, key: String(row.key) }, pending: true });
    return false;
  }, [active, hostRef, pane, rowsRef, sessionKey, syncDockInset, viewport]);

  return { pendingIndex, pendingPlace, landPendingPlace };
}

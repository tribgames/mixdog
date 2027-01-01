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
import {
  hiddenPositionsAfter,
  hiddenPositionsBefore,
  historyPositionOf,
} from '../../../../packages/protocol-client/src/rows.ts';
import { entryParseWaitMs, parseStreamingMarkdownAst } from './markdown-worker-client';
import { usePaneKey } from './pane-key-context';
import { useSurfaceActive } from './surface-activity';
import { transcriptDockInset } from './transcript-list-dock-inset';
import { groupSteps, type TranscriptRowModel } from './transcript-rows';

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
  /** With 'center': the text a find matched in the row. A row taller than the view puts its first match mid-view. */
  readonly find?: string;
  /** The record the row under it shows: where the reader is put when the place's own record is no longer held. */
  readonly next?: string;
  /** The row's measured height and the viewport's width and height when the place was told: a list of another width
   *  or text size shows the row at another height, and the place is the row's top either way. */
  readonly size?: number;
  readonly viewport?: { readonly width: number; readonly height: number };
  /** The replies there were waited for (`unparsedAt`): the reader is taken there now, parsed or not. */
  readonly ready?: true;
}

interface Kept {
  place: ReaderPlace;
  /** Told from outside the list that shows it (a list that left, a jump): the list that shows the session puts the
   *  reader there, and tells nothing of its own until it has. */
  pending: boolean;
  /** Put as near as the rows allowed, and still owed: the list puts it again as the rows under it grow
   *  (TranscriptList.tsx `landOwedPlace`). */
  owed?: boolean;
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

/** Whether the list that shows the session put its reader as near its place as its rows allowed and still owes it:
 *  standing at the end then is no return to the end (use-transcript-follow.ts). */
export function owedReaderPlace(pane: string, session: string): boolean {
  return kept(pane, session)?.owed === true;
}

/** Opens the pane's view of the session at a record: the rows around it are read if they are not held, and the reader
 *  is put on its row. */
export function openReaderPlace(pane: string, session: string, place: ReaderPlace): void {
  keep(pane, session, { place, pending: true });
  changed();
}

/** Each list on screen tells its reader's place as it stands now. */
const tellers = new Set<() => void>();

/** Where the reader of the session is, in the pane that shows it; null for one who follows the end. */
export function readerPlaceNow(session: string): ReaderPlace | null {
  for (const tell of [...tellers]) tell();
  for (const [pane, ofPane] of places) {
    const place = scopes.has(pane) ? undefined : ofPane.get(session)?.place;
    if (place) return place;
  }
  return null;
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
export function useSessionEntry(session: string, waitingForLane = false): void {
  const pane = useReaderPane();
  const entered = useRef<string | null>(null);
  if (entered.current !== session) {
    entered.current = session;
    keep(pane, session, null);
  } else if (waitingForLane) {
    // A new tail can start at the next record. That doesn't mean the reader's record is gone: ask for it
    // rather than applying its offset to the next row.
    const place = pendingReaderPlace(pane, session);
    if (place?.next !== undefined) {
      const { next: _next, ...exact } = place;
      keep(pane, session, { place: exact, pending: true });
    }
  }
}

/** Re-renders the caller when a place is opened or voided from outside its list. */
export function useReaderPlaceVersion(): number {
  return useSyncExternalStore(subscribe, readVersion, readVersion);
}

function itemsOf(row: TranscriptRowModel) {
  if (row._tag === 'ToolActivity') return groupSteps(row);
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

/** Whether `item` stands at the record at `position`: its own, or one drawn as nothing right before it. */
const standsAt = (item: unknown, position: string): boolean =>
  historyPositionOf(item) === position ||
  historyPositionOf(item, 'after') === position ||
  hiddenPositionsBefore(item).includes(position);

/** Whether `row` shows the record at `position`. */
function rowShowsPosition(row: TranscriptRowModel, position: string): boolean {
  return itemsOf(row).some((item) => standsAt(item, position));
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

/** Where a place whose record `items` holds but no row of `rows` shows (a record the rows hide) puts its reader: on the
 *  row of the first record after it that one shows, at that row's top, else at the end (a record hidden after the last
 *  row included). Null for a place with a row, or whose record `items` does not hold. */
export function placeOffRows(
  rows: readonly TranscriptRowModel[],
  items: readonly unknown[],
  place: ReaderPlace
): ReaderPlace | 'end' | null {
  if (rowOfPlace(rows, place) >= 0) return null;
  const at = items.findIndex(
    (item) => standsAt(item, place.position) || hiddenPositionsAfter(item).includes(place.position)
  );
  if (at < 0) return null;
  const shown = new Set<string>();
  for (const row of rows) {
    for (const item of itemsOf(row)) {
      const position = historyPositionOf(item);
      if (position !== undefined) shown.add(position);
    }
  }
  for (let index = at + 1; index < items.length; index += 1) {
    const position = historyPositionOf(items[index]);
    if (position !== undefined && shown.has(position)) return { position, top: place.top === 'center' ? 'center' : 0 };
  }
  return 'end';
}

/** Which rows of a list paint (transcript-list-row-nodes.ts): one definition for the list's gaps and its reader's places. */
export interface PaintedRows {
  paints(index: number): boolean;
  /** The nearest row below `index` that paints, or the rows' count. */
  below(index: number): number;
}

/** The row the list puts a reader at `place` on: the place's row (`rowOfPlace`) when it paints, else the first row under
 *  it that does. The rows' count when none under it paints (the reader is at the end); -1 when no row shows the place. */
export function paintedRowOfPlace(
  rows: readonly TranscriptRowModel[],
  place: ReaderPlace,
  painted: PaintedRows
): number {
  const index = rowOfPlace(rows, place);
  if (index < 0 || painted.paints(index)) return index;
  return painted.below(index);
}

/** The rows in a reader's view, by index, for each mounted list's viewport. */
const views = new WeakMap<Element, () => { from: number; to: number } | null>();

/** The first and last rows in the reader's view of the list in `viewport`, from where it is scrolled to now (the rows
 *  it draws follow a frame later). */
export function readerRows(viewport: Element): { from: number; to: number } | null {
  return views.get(viewport)?.() ?? null;
}

/** Whether `item` is the row the list put its reader on (`placedRow`) and still crosses the top of the view at `top`:
 *  its size settling (a body that was not ready when the reader was put there) then moves what is under it, never its
 *  top. Once the reader has moved off the row it is a row like any other. */
export function holdsReaderTop(
  placedRow: MutableRefObject<unknown>,
  item: { key: unknown; start: number; end: number },
  top: number
): boolean {
  if (placedRow.current !== item.key) return false;
  if (item.start <= top && item.end > top) return true;
  placedRow.current = undefined;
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
   *  dock-visible viewport, on the first match of `find` when the row is taller than it),
   *  returning the resolved numeric `top` once mounted and landed,
   *  or `null` when the row must be mounted first. */
  landReaderPlace(index: number, key: unknown, top: number | 'center', find?: string): number | null;
  /** Whether the place last landed was out of the rows' reach, and is still owed. */
  owesReaderPlace?(): boolean;
}

/** Normal-Flow reader-place integration: zero render-phase scroll mutations.
 *  Reports the top visible stored record on scroll/unmount, and resolves any
 *  pending `ReaderPlace` in layout effects once the viewport is laid out. */
export function useFlowReaderPlace({
  sessionKey,
  viewport,
  rowsRef,
  hostRef,
  placedRowRef,
  deviation,
  syncDockInset,
  painted,
  unparsedAt,
}: {
  sessionKey: string;
  viewport: { readonly current: HTMLDivElement | null };
  rowsRef: MutableRefObject<readonly TranscriptRowModel[]>;
  hostRef: MutableRefObject<FlowReaderHost>;
  /** Takes the key of the row the reader is put on: the place names that row's top. */
  placedRowRef: MutableRefObject<unknown>;
  deviation: { amount(): number };
  syncDockInset: () => boolean;
  /** The rows the list paints; without it every row does. */
  painted?: { readonly current: PaintedRows | null };
  /** The replies a view put at `place` on the row `index` would show without their text, too long for the commit that
   *  puts it there: it is put there once they are parsed. */
  unparsedAt?: (index: number, place: ReaderPlace) => readonly string[];
}): {
  pendingIndex: number;
  pendingPlace: ReaderPlace | null;
  landPendingPlace: () => boolean;
  /** The list no longer owes the place it landed short of: reached, or let go. */
  settleOwedPlace: () => void;
} {
  const pane = useReaderPane();
  const active = useSurfaceActive();
  useReaderPlaceVersion();
  const opened = active ? pendingReaderPlace(pane, sessionKey) : null;
  const placeRow = useCallback(
    (place: ReaderPlace): number => {
      const rows = rowsRef.current;
      const paints = painted?.current;
      return paints ? paintedRowOfPlace(rows, place, paints) : rowOfPlace(rows, place);
    },
    [painted, rowsRef]
  );
  const openedAt = opened ? placeRow(opened) : -1;
  const unparsed = opened && !opened.ready && openedAt >= 0 ? (unparsedAt?.(openedAt, opened) ?? []) : [];
  const waits = unparsed.length > 0;
  // biome-ignore lint/correctness/useExhaustiveDependencies: `unparsed` is of the place as it was opened
  useLayoutEffect(() => {
    if (!opened || !waits) return undefined;
    const go = () => {
      if (pendingReaderPlace(pane, sessionKey) === opened)
        openReaderPlace(pane, sessionKey, { ...opened, ready: true });
    };
    void Promise.all(unparsed.map((text) => parseStreamingMarkdownAst(text))).then(go);
    const late = setTimeout(
      go,
      unparsed.reduce((ms, text) => ms + entryParseWaitMs(text), 0)
    );
    return () => clearTimeout(late);
  }, [opened, waits, pane, sessionKey]);
  const pendingPlace = waits ? null : opened;
  const placedAt = waits ? -1 : openedAt;
  // A place with no painted row under it is at the end: there is no row to mount for it.
  const pendingIndex = placedAt < rowsRef.current.length ? placedAt : -1;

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
      // A place the list still owes is the reader's until it is reached or let go (`settleOwedPlace`).
      const entry = kept(pane, sessionKey);
      if (scopes.has(pane) || entry?.pending) return;
      // Its pane went out of the layout (a carousel's): the view reads its top, and the reader is where it last was, or
      // where it is still owed to be.
      if (element.clientHeight === 0 && hostRef.current.getViewportHeight() > 0) {
        if (entry && pending) keep(pane, sessionKey, { place: entry.place, pending });
        return;
      }
      if (entry?.owed) return;
      const place = capture();
      if (place === undefined) return;
      keep(pane, sessionKey, place ? { place, pending } : null);
    };
    const onScroll = (): void => tell(false);
    element.addEventListener('scroll', onScroll, { passive: true });
    tellers.add(onScroll);
    views.set(element, inView);
    attachedRef.current = {
      element,
      pane,
      sessionKey,
      release: () => {
        element.removeEventListener('scroll', onScroll);
        tellers.delete(onScroll);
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
    const index = placeRow(place);
    // Only rows that paint nothing stand at or after the place's row: its reader is at the end.
    if (index >= rows.length) {
      voidReaderPlace(pane, sessionKey);
      return false;
    }
    const row = rows[index];
    if (!row) return false;
    syncDockInset();
    const landedTop = host.landReaderPlace(index, row.key, place.top, place.find);
    if (landedTop !== null) {
      placedRowRef.current = row.key;
      keep(pane, sessionKey, {
        place: { ...place, key: String(row.key), top: landedTop },
        pending: false,
        owed: host.owesReaderPlace?.() === true,
      });
      return true;
    }
    keep(pane, sessionKey, { place: { ...place, key: String(row.key) }, pending: true });
    return false;
  }, [active, hostRef, pane, placedRowRef, placeRow, rowsRef, sessionKey, syncDockInset, viewport]);

  const settleOwedPlace = useCallback((): void => {
    const entry = kept(pane, sessionKey);
    if (entry?.owed) keep(pane, sessionKey, { ...entry, owed: false });
  }, [pane, sessionKey]);

  return { pendingIndex, pendingPlace, landPendingPlace, settleOwedPlace };
}

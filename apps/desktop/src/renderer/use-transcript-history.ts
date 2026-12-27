import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useReducer,
  useRef,
  useState,
  useSyncExternalStore,
  type RefObject,
} from 'react';
import {
  hiddenPositionsAfter,
  hiddenPositionsBefore,
  historyPositionOf,
} from '../../../../packages/protocol-client/src/rows.ts';
import { WINDOW_LEAD_ROWS } from '../../../../packages/protocol-client/src/transcript-window.ts';
import { TRANSCRIPT_WINDOW_READER_WAIT_MS } from '../../../../packages/protocol-client/src/request-limits.ts';
import type { DesktopTranscriptMove } from '../shared/contract-session';
import type { TranscriptItem } from './desktop-types';
import { transcriptTurnKeys } from './renderer-logic.mjs';
import { useSurfaceActive } from './surface-activity';
import { createSettledProjector } from './transcript-rows';
import { prefetchTurnChanges, type TurnChangesRef } from './turn-changes-model';
import { defaultSessionLaneStore } from './session-lane-store';
import { noteHistoryPageRequest } from './tool-output-prefetch';
import {
  pendingReaderPlace,
  readerPlace,
  rowOfPlace,
  type ReaderPlace,
  useReaderPane,
  useReaderPlaceVersion,
  voidReaderPlace,
} from './transcript-list-reader-place';
import { subscribeRemoteReturn, watchRemoteLink, whenRemoteLinkSettled } from './remote-connection-state';
import { requestTranscriptJump } from './transcript-jump';
import { TRANSCRIPT_MIN_ROW_PX } from './transcript-virtual-cache';
import {
  nextTranscriptHistoryLimit,
  nextTranscriptTailLimit,
  TRANSCRIPT_HISTORY_PAGE_ITEMS,
  TranscriptHistoryPager,
  type TranscriptPagingOutcome,
} from './transcript-history';
import { transcriptScrollExtent, transcriptScrollGeometryRegistered } from './use-transcript-follow';

/** The floor of the scroll lead (an unmeasured or tiny pane). */
export const TRANSCRIPT_HISTORY_TOP_PX = 320;

/** Viewport heights above the reader at which a scroll asks for older history:
 *  covers a page's round trip at the 15k px/s a repeated fling is boosted to (#104, Android). */
const TRANSCRIPT_HISTORY_LEAD_VIEWPORTS = 10;

/** Pages one entry may ask for to extend a scrollable first window toward the
 *  lead (see useTranscriptHistoryFill). */
const TRANSCRIPT_HISTORY_FILL_LEAD_PAGES = 4;

/** Scroll offset at or below which older history is requested. */
export function transcriptHistoryLead(viewportHeight: number): number {
  return Math.max(TRANSCRIPT_HISTORY_TOP_PX, viewportHeight * TRANSCRIPT_HISTORY_LEAD_VIEWPORTS);
}

/** While the whole transcript sits within the scroll lead, asks for older
 *  history, again whenever what the paging holds changes (`revision`:
 *  useTranscriptWindow's) or the rows' measured height changes. Each time it
 *  only asks: whether a page is already on its way, or none can come, is
 *  `requestEarlier`'s to answer from the window held then, so no order of a
 *  page's publication and its acknowledgement leaves the pane unasked. A pane
 *  that already scrolls extends toward the lead by at most
 *  TRANSCRIPT_HISTORY_FILL_LEAD_PAGES pages per entry; past that the scroll
 *  lead asks. Returns whether the rows shown are yet to be checked: until
 *  then, a read of older rows may still be asked for them. */
export function useTranscriptHistoryFill(
  viewport: RefObject<HTMLElement | null>,
  requestEarlier: () => void,
  revision: unknown,
  ready: boolean,
  visibleOnly = false
): () => boolean {
  const requestRef = useRef(requestEarlier);
  requestRef.current = requestEarlier;
  const revisionRef = useRef(revision);
  revisionRef.current = revision;
  const readyRef = useRef(ready);
  readyRef.current = ready;
  const checkedAt = useRef<unknown>(UNCHECKED);
  const checkRef = useRef<(() => void) | null>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: revision is the trigger that re-checks after a page lands
  useEffect(() => {
    checkRef.current?.();
  }, [revision]);
  useEffect(() => {
    const root = viewport.current;
    if (!ready || !root) return undefined;
    let overflowing = false;
    let space: Element | null = null;
    // Revisions a lead page was asked at, this entry.
    const leadPages = new Set<unknown>();
    // The virtual list writes its total height to this spacer directly.
    const observer =
      typeof ResizeObserver === 'function'
        ? new ResizeObserver((entries) => {
            // Once the rows overflow the lead, scrolling takes over: only a viewport
            // resize can make the pane unfilled again. In visible-only mode, blank rows
            // collapsing from estimates to 0px also shrink the spacer and must re-check.
            if (!visibleOnly && overflowing && !entries.some((entry) => entry.target === root)) return;
            check();
          })
        : null;
    const check = (): void => {
      // No timeline yet, no rows to fill: the extent would come from a forced
      // layout of an empty pane. The row count that mounts it checks again.
      if (!transcriptScrollGeometryRegistered(root)) {
        checkedAt.current = revisionRef.current;
        return;
      }
      const next = root.querySelector('.transcript-virtual-space');
      if (observer && next !== space) {
        if (space) observer.unobserve(space);
        space = next;
        if (space) observer.observe(space);
      }
      const extent = transcriptScrollExtent(root);
      if (visibleOnly) {
        if (extent.viewportHeight <= 0) return;
        checkedAt.current = revisionRef.current;
        overflowing = extent.maxScrollTop >= 1;
        if (overflowing) return;
        requestRef.current();
        return;
      }
      checkedAt.current = revisionRef.current;
      overflowing = extent.maxScrollTop > transcriptHistoryLead(extent.viewportHeight);
      if (overflowing) return;
      if (extent.maxScrollTop > TRANSCRIPT_HISTORY_TOP_PX) {
        const revision = revisionRef.current;
        if (!leadPages.has(revision) && leadPages.size >= TRANSCRIPT_HISTORY_FILL_LEAD_PAGES) return;
        leadPages.add(revision);
      }
      requestRef.current();
    };
    observer?.observe(root);
    checkRef.current = check;
    check();
    return () => {
      observer?.disconnect();
      checkedAt.current = UNCHECKED;
      if (checkRef.current === check) checkRef.current = null;
    };
  }, [viewport, ready, visibleOnly]);
  return useCallback(() => readyRef.current && !Object.is(checkedAt.current, revisionRef.current), []);
}

const UNCHECKED = Symbol('unchecked');

/** The one page asked of the host. It belongs to the window it was asked of, named by where that window began and by its
 *  generation: everything else about it (whether it is still on its way, whether another may be asked) is read from the window
 *  held at the moment of the question (`standing`). */
interface PageRequest {
  /** Where the window began when the page was asked. */
  at: unknown;
  /** The window's generation then: a rewind makes another window of it, though it begins at the same item. */
  generation: unknown;
  /** The rows the page asked the window to hold. */
  limit: number;
  /** 'none': the host answered that nothing older could join the window where it begins (the core's view ends there). */
  outcome: 'open' | 'none';
  /** Ends the background-read hold (tool-output-prefetch.ts) the page keeps while it is on its way (once). */
  release: () => void;
}

interface HistoryPaging {
  sessionId: string;
  /** The largest window a host that predates `transcriptHasOlder` has taken. */
  limit: number;
  request: PageRequest | null;
}

/** What the host states of the thread's live tail window (`transcriptHistoryOf`), and the rows the pane holds of it. */
interface WindowFacts {
  start: unknown;
  generation: unknown;
  count: number;
  /** 'unknown': the host states neither; it is asked by row counts (`nextTranscriptHistoryLimit`). */
  history: 'held' | 'older' | 'unknown';
}

/** What the core holds above the window a state shows, as the state says it: `transcriptHistory` when the host states it, the
 *  older `transcriptHasOlder` when it is a boolean, and 'unknown' only for a host that says neither. An absent
 *  `transcriptHasOlder` beside a stated history is never read. */
export function transcriptHistoryOf(state: {
  transcriptHistory?: unknown;
  transcriptHasOlder?: unknown;
}): WindowFacts['history'] {
  if (state.transcriptHistory === 'held' || state.transcriptHistory === 'older') return state.transcriptHistory;
  if (typeof state.transcriptHasOlder === 'boolean') return state.transcriptHasOlder ? 'older' : 'held';
  return 'unknown';
}

const newPaging = (sessionId: string): HistoryPaging => ({
  sessionId,
  limit: TRANSCRIPT_HISTORY_PAGE_ITEMS,
  request: null,
});

function endRequest(paging: HistoryPaging, request: PageRequest): void {
  request.release();
  if (paging.request === request) paging.request = null;
}

/** The request as it stands against the window held now, or null once it is over: the window is another one (it begins
 *  elsewhere, or a reset made a new generation of it), the thread's start is held, or newer rows already make up the rows it
 *  asked for (it would bring nothing: the next question asks anew). Until then an open request is a page on its way, whether
 *  or not the host has acknowledged it, and one answered 'none' says the window grows no further here. */
function standing(paging: HistoryPaging, facts: WindowFacts): PageRequest | null {
  const request = paging.request;
  if (!request) return null;
  const here =
    Object.is(request.at, facts.start) && Object.is(request.generation, facts.generation) && facts.history !== 'held';
  const wanted = request.outcome === 'none' || facts.history === 'unknown' || facts.count < request.limit;
  if (here && wanted) return request;
  endRequest(paging, request);
  return null;
}

/** Whether a read of older rows this pane asked of the host for `sessionId` is still unanswered, and the call that counts
 *  one out until it settles (landed, refused or failed). A read of a session the pane left counts for nothing. */
function useOlderReads(sessionId: string): [boolean, (read: Promise<unknown>) => void] {
  const [out, setOut] = useState({ sessionId, count: 0 });
  const track = useCallback(
    (read: Promise<unknown>) => {
      const add = (step: number) =>
        setOut((now) =>
          now.sessionId === sessionId
            ? { sessionId, count: now.count + step }
            : step > 0
              ? { sessionId, count: 1 }
              : now
        );
      add(1);
      const end = () => add(-1);
      void read.then(end, end);
    },
    [sessionId]
  );
  return [out.sessionId === sessionId && out.count > 0, track];
}

/**
 * The rows a pane renders and how it pages. On the live tail (following, or a
 * host that cannot read history by position) older history grows the
 * session's window as before. A reader who scrolled up pages through a
 * history window of its own (TranscriptHistoryPager): at most
 * TRANSCRIPT_WINDOW_MAX_ITEMS items within their character bound, read by
 * position from the daemon, never patched by live frames; at the bottom it
 * returns to a fresh live tail.
 */
export function useTranscriptWindow<T extends { readonly id?: unknown }>(
  sessionId: string,
  liveItems: readonly T[],
  liveHasOlder: boolean | undefined,
  following: boolean,
  /** Where the live tail's window begins (`transcriptWindowStart`). */
  liveWindowStart?: string,
  /** Its generation (`transcriptGeneration`). */
  liveGeneration?: number,
  /** The window the core holds for this connection, when the transcript is positioned (`transcriptPositioned`). */
  positioned?: PositionedFacts<T>,
  /** An agent chat or bot room: enables visible-extent paging past hidden tool rows. */
  agentMode = false
) {
  const legacy = useLegacyTranscriptWindow(
    positioned ? '' : sessionId,
    liveItems,
    liveHasOlder,
    following,
    liveWindowStart,
    liveGeneration
  );
  const held = usePositionedTranscriptWindow(
    positioned ? sessionId : '',
    liveItems,
    liveHasOlder,
    following,
    positioned,
    agentMode
  );
  return positioned ? held : legacy;
}

/** What a positioned state says of its window (protocol-client `desktopSessionState`). */
export interface PositionedFacts<T> {
  /** The stretches held apart from the tail (`transcriptViews`), the one asked for last being last: each pane is shown
   *  the one its reader is in. `older`, `newer`: it continues that way. */
  views: readonly PositionedStretch<T>[];
  /** `transcriptWindowVersion`: the window changed. */
  version: number;
}

export interface PositionedStretch<T> {
  items: readonly T[];
  older: boolean;
  newer: boolean;
}

/** The stretches of a state, the same list for the same state's: a pane that reads them keeps its memo. */
const stretchesOf = new WeakMap<object, readonly PositionedStretch<unknown>[]>();
function stretches<T>(state: Record<string, unknown>): readonly PositionedStretch<T>[] {
  const listed = state.transcriptViews;
  // A state that lists none (a preview kept of a hidden session, an older host) states the one stretch it has.
  const source = Array.isArray(listed) ? listed : state.transcriptViewItems;
  if (!Array.isArray(source)) return NO_STRETCHES;
  const known = stretchesOf.get(source);
  if (known) return known as readonly PositionedStretch<T>[];
  const made: PositionedStretch<T>[] = Array.isArray(listed)
    ? (listed as { items: T[]; before?: boolean; after?: boolean }[]).map((view) => ({
        items: view.items,
        older: view.before === true,
        newer: view.after === true,
      }))
    : [
        {
          items: source as T[],
          older: state.transcriptHistoryBefore === true,
          newer: state.transcriptHistoryAfter === true,
        },
      ];
  stretchesOf.set(source, made);
  return made;
}
const NO_STRETCHES: readonly never[] = [];

/** The facts of a positioned state, or undefined for a state of another window. */
export function positionedFactsOf<T>(state: Record<string, unknown>): PositionedFacts<T> | undefined {
  if (state.transcriptPositioned !== true) return undefined;
  return {
    views: stretches<T>(state),
    version: typeof state.transcriptWindowVersion === 'number' ? state.transcriptWindowVersion : 0,
  };
}

/** The stored records each list of items shows, read once per list. */
const shownPositions = new WeakMap<object, Set<string>>();
function shows(items: readonly unknown[] | null, position: string): boolean {
  if (!items || items.length === 0) return false;
  let positions = shownPositions.get(items);
  if (!positions) {
    positions = new Set();
    for (const item of items) {
      const before = historyPositionOf(item);
      const after = historyPositionOf(item, 'after');
      if (before !== undefined) positions.add(before);
      if (after !== undefined) positions.add(after);
      for (const hidden of hiddenPositionsBefore(item)) positions.add(hidden);
      for (const hidden of hiddenPositionsAfter(item)) positions.add(hidden);
    }
    shownPositions.set(items, positions);
  }
  return positions.has(position);
}

/** The changed-files cards of the rows around `place` in `items`, as the list will draw them
 *  (transcript-rows.ts places a turn's card on the row that ends it). */
function cardsAround(
  project: ReturnType<typeof createSettledProjector>['project'],
  sessionId: string,
  items: readonly unknown[],
  place: ReaderPlace
): TurnChangesRef[] {
  const settled = items as readonly TranscriptItem[];
  const { rows } = project({
    sessionKey: sessionId,
    items: settled,
    turnKeys: transcriptTurnKeys(settled) as string[],
    failedTurns: NO_TURNS,
  });
  const at = rowOfPlace(rows, place);
  if (at < 0) return [];
  const reach = Math.ceil((typeof window === 'undefined' ? 0 : window.innerHeight) / TRANSCRIPT_MIN_ROW_PX);
  const cards: TurnChangesRef[] = [];
  for (let index = Math.max(0, at - reach); index < rows.length && index <= at + reach; index += 1) {
    const row = rows[index];
    if ((row?._tag === 'AssistantPart' || row?._tag === 'Error') && row.turnChanges) cards.push(row.turnChanges);
  }
  return cards;
}
const NO_TURNS: ReadonlySet<string> = new Set();

/** The changed-files cards of the rows around `place` in `items` are asked for as the rows arrive, so that a row
 *  mounts with the reply held where the core has answered by then (TurnChangesCard.tsx starts from it). Only the cards
 *  a view mounts hold its reveal for their reads; nothing waits for these. */
function usePlaceCards(
  sessionId: string,
  items: readonly unknown[] | null,
  place: ReaderPlace | null,
  shownItems: readonly unknown[] | null,
  release: boolean
): void {
  const projector = useRef<ReturnType<typeof createSettledProjector> | null>(null);
  const position = place?.position ?? '';
  const asked = useRef<{ sessionId: string; items: readonly unknown[]; position: string } | null>(null);
  useEffect(() => {
    if (release || !sessionId) {
      asked.current = null;
      projector.current = null;
      return;
    }
    const staleSession = asked.current !== null && asked.current.sessionId !== sessionId;
    const staleItems = !place && asked.current !== null && asked.current.items !== shownItems;
    if (staleSession || staleItems) {
      asked.current = null;
      projector.current = null;
    }
    if (!items || !place || (asked.current?.items === items && asked.current.position === position)) return;
    asked.current = { sessionId, items, position };
    projector.current ??= createSettledProjector();
    for (const card of cardsAround(projector.current.project, sessionId, items, place))
      prefetchTurnChanges(sessionId, card.checkpointId, card.boundary);
  });
}

const subscribeLive = (listener: () => void): (() => void) => defaultSessionLaneStore.subscribeApprovals(listener);

/** A positioned transcript's rows and paging: the core holds the followed tail and one stretch apart from it, for
 *  every pane of the session. Which of them a pane shows is the pane's own: the one that holds the record its reader
 *  is on (transcript-list-reader-place.ts), or the tail's for a reader who follows the end. A state that holds neither
 *  is not this pane's view: the pane keeps the rows it shows and asks for the window around its reader's record (`at`),
 *  once when it has no rows to show (a return to a session whose window was let go, a record opened from outside) and
 *  otherwise when its reader next moves. A record the history no longer holds leaves the reader at the end.
 *
 *  The pane says where the reader is (`readerAt`: the first and last items in its view) on every scroll and whenever
 *  the window shown changes (`revision`); the window asks for the page that view is near and lets go of the rows far
 *  from it (`moveTranscriptWindow`), and the rows arrive as the session's state. */
function usePositionedTranscriptWindow<T extends { readonly id?: unknown }>(
  sessionId: string,
  liveItems: readonly T[],
  liveHasOlder: boolean | undefined,
  following: boolean,
  facts: PositionedFacts<T> | undefined,
  agentMode = false
) {
  const pane = useReaderPane();
  useReaderPlaceVersion();
  const live = useSyncExternalStore(
    subscribeLive,
    () => sessionId !== '' && defaultSessionLaneStore.liveSessionIds().has(sessionId)
  );
  const [olderReading, trackOlder] = useOlderReads(sessionId);
  // A move belongs to the session it was asked for (the pane outlives the sessions it shows), and each goes out as
  // it is asked: the window knows where this reader is now, also while an earlier move of it is out. The window
  // takes one at a time, the latest asked replacing the one waiting, but for a record to open (`at`: always read).
  // `done` is told whether the move was served, or null when its request failed or went unanswered (protocol-client
  // `TRANSCRIPT_WINDOW_TIMEOUT_MS`), and whether one not served was `cut`: the phone was away from its PC meanwhile, so
  // the answer says nothing of the read. A pane that left the session (`leave`) is told nothing.
  // One that failed over a live link is asked once more before it is told, within the reader's one wait: rows answered past the
  // request's bound are in the window by then, and a request lost on its way is a new one. `again` is what this reader still
  // wants of it by then, from where it stands: null when it was hidden, or wants something else.
  const { move, leave } = useMemo(() => {
    const out = new Set<ReturnType<typeof watchRemoteLink>>();
    return {
      move(
        asked: DesktopTranscriptMove,
        done?: (served: boolean | null, cut: boolean) => void,
        again?: () => DesktopTranscriptMove | null
      ): Promise<void> | undefined {
        const ask = window.mixdogDesktop?.moveTranscriptWindow;
        if (!sessionId || !ask) return undefined;
        // The window is one for every pane of the session: each move says whose it is.
        const to = { ...asked, reader: pane };
        const askedAt = Date.now();
        const release = to.kind === 'follow' ? () => undefined : noteHistoryPageRequest();
        const link = done ? watchRemoteLink() : null;
        if (link) out.add(link);
        const settle = (served: boolean | null, error?: unknown): void => {
          release();
          if (!link || !out.delete(link)) return;
          link.stop();
          done?.(served, served !== true && link.lost(error));
        };
        return Promise.resolve()
          .then(() => ask(sessionId, to))
          .catch((error: unknown) => {
            const left = askedAt + TRANSCRIPT_WINDOW_READER_WAIT_MS - Date.now();
            const wanted = link && out.has(link) && !link.lost(error) && left > 0 ? again?.() : null;
            if (!wanted) throw error;
            return new Promise<boolean>((resolve, reject) => {
              const waited = window.setTimeout(() => reject(error), left);
              void Promise.resolve(ask(sessionId, { ...wanted, reader: pane }))
                .then(resolve, reject)
                .finally(() => window.clearTimeout(waited));
            });
          })
          .then(
            (served) => settle(served === true),
            (error: unknown) => settle(null, error)
          );
      },
      leave() {
        for (const link of out) link.stop();
        out.clear();
      },
    };
  }, [pane, sessionId]);
  // A read the visit waited on that failed: the place it was to open at (null: the page above a tail that fills nothing),
  // and the window it was asked of. The rows in hand are shown meanwhile; Retry asks again. A `cut` one is no failure to
  // tell: it is asked again once the link is back.
  const [failed, setFailed] = useState<{
    sessionId: string;
    place: ReaderPlace | null;
    version: number | undefined;
    cut?: boolean;
  } | null>(null);
  const [retries, setRetries] = useState(0);
  // The pane reads the session's window while it shows the session: closed, hidden or showing another, it withdraws,
  // and the window lets go of what only this pane held (protocol-client `moveTranscriptWindow`: a `follow` is a
  // reader that stands nowhere apart). Back on the session, it opens its place again like any return.
  const active = useSurfaceActive();
  useEffect(() => {
    if (!active || !sessionId) return undefined;
    return () => void move({ kind: 'follow' });
  }, [active, move, sessionId]);
  const views = facts?.views ?? (NO_STRETCHES as readonly PositionedStretch<T>[]);
  const opening = sessionId ? pendingReaderPlace(pane, sessionId) : null;
  const placeOf = () => opening ?? (sessionId ? readerPlace(pane, sessionId) : null);
  const reader = following && !opening ? null : placeOf();
  // The rows this pane showed last: what it keeps when the state holds no stretch of its reader's.
  const shown = useRef<{ sessionId: string; items: readonly T[] | null }>({ sessionId, items: null });
  if (shown.current.sessionId !== sessionId) shown.current = { sessionId, items: null };
  let items: readonly T[];
  // The stretch that holds the reader's record, or the record under it when that one is gone from the history.
  const holds = (stretch: readonly T[] | null): boolean =>
    reader !== null && (shows(stretch, reader.position) || (reader.next !== undefined && shows(stretch, reader.next)));
  // Of the stretches apart, the one asked for last is looked at first.
  const apart = (has: (stretch: readonly T[]) => boolean): readonly T[] | undefined => {
    for (let at = views.length - 1; at >= 0; at -= 1) {
      const stretch = views[at]?.items;
      if (stretch && has(stretch)) return stretch;
    }
    return undefined;
  };
  const on = (stretch: readonly T[]): boolean => reader !== null && shows(stretch, reader.position);
  const inLive = (has: (stretch: readonly T[]) => boolean): readonly T[] | undefined =>
    has(liveItems) ? liveItems : undefined;
  const held: readonly T[] | null = reader
    ? (apart(on) ?? inLive(on) ?? apart(holds) ?? inLive(holds) ?? null)
    : liveItems;
  const detached = held === null;
  // Rows the pane is to open at are shown as they arrive: a reply not parsed yet is drawn as tall as its parse, and the
  // list keeps its reader on the row as bodies land (TranscriptList.tsx).
  const arriving = held !== null && held !== shown.current.items ? held : null;
  items = held ?? shown.current.items ?? (EMPTY_ITEMS as readonly T[]);
  if (held !== null) shown.current.items = items;
  const historyActive = items !== liveItems;
  usePlaceCards(sessionId, arriving, opening, items, !opening && !historyActive);
  const inView = views.find((view) => view.items === items);
  // A reader back on the tail lets go of the stretch it read apart from it; the window keeps the ones other panes
  // stand in (protocol-client `windowWant`). The tail itself is kept as it grows: following asks for nothing while
  // the tail's run is what is held.
  const loose = following && !opening && views.length > 0;
  // biome-ignore lint/correctness/useExhaustiveDependencies: each new window version lets go of the stretch again.
  useEffect(() => {
    if (loose) move({ kind: 'follow' });
  }, [loose, move, facts?.version]);
  const hasOlder = inView ? inView.older : !historyActive && liveHasOlder;
  const hasNewer = historyActive && (inView ? inView.newer : items.length > 0);
  // Rows kept on screen while their stretch is away are of no stretch held: what lies above them is not known.
  const atStart = inView ? inView.older === false : !historyActive && liveHasOlder === false;
  const lastId = items.at(-1)?.id;
  // A tail with no row names none: an id the window does not hold reads at the tail's newest end (protocol-client
  // transcript-window.ts `reading`).
  const tailAnchor = items.length === 0 ? '' : lastId === undefined || lastId === null ? null : String(lastId);
  // A reader of a tail with no row has no row to be away from: until entry re-arms follow (use-conversation-follow-
  // effects.ts, a commit later), `following` is still the session's the pane showed before.
  const atTail = following || items.length === 0;
  const initialBackfillId =
    active &&
    sessionId &&
    facts &&
    atTail &&
    !opening &&
    !historyActive &&
    hasOlder === true &&
    items.length < WINDOW_LEAD_ROWS &&
    tailAnchor !== null
      ? tailAnchor
      : null;
  const versionKey = `${sessionId}\n${live}\n${facts?.version}\n${historyActive}`;
  const olderAsked = useRef('');
  if (!active) olderAsked.current = '';
  // Its answers are not heard any more: what it asked is asked anew when the pane is back on the session.
  useLayoutEffect(
    () => () => {
      leave();
      olderAsked.current = '';
    },
    [leave]
  );
  const olderInFlight = useRef({ sessionId, count: 0 });
  if (olderInFlight.current.sessionId !== sessionId) olderInFlight.current = { sessionId, count: 0 };
  const trackOlderRead = useCallback(
    (read: Promise<void>) => {
      const state = olderInFlight.current;
      state.count += 1;
      const done = read.finally(() => {
        if (olderInFlight.current === state) state.count = Math.max(0, state.count - 1);
      });
      trackOlder(done);
    },
    [trackOlder]
  );
  // The backfill this render owes and has not asked yet counts as a read out from this render on: the pane is not
  // revealed in the frames before its effect asks.
  const backfill =
    initialBackfillId !== null ? `${sessionId}\n${initialBackfillId}\n${live}\n${facts?.version}\n${retries}` : '';
  const backfillAsked = useRef('');
  /** What this reader wants now, read when a move of it failed. */
  const wants = useRef({ backfill: null as string | null, at: '', page: '' });
  /** The rows in the reader's view, as it last said. */
  const viewed = useRef({ sessionId, first: '', last: '', end: false });
  if (viewed.current.sessionId !== sessionId) viewed.current = { sessionId, first: '', last: '', end: false };
  const backfillOwed =
    backfill !== '' &&
    backfillAsked.current !== backfill &&
    (!agentMode || olderAsked.current !== versionKey) &&
    Boolean(window.mixdogDesktop?.moveTranscriptWindow);
  // biome-ignore lint/correctness/useExhaustiveDependencies: re-trigger when the session goes live or the window advances.
  useEffect(() => {
    // A place opened in this commit's layout (a search hit's jump) is read around instead: a read of the tail sent
    // first would hold its read back.
    if (initialBackfillId === null || pendingReaderPlace(pane, sessionId)) return;
    if (agentMode && olderAsked.current === versionKey) return;
    backfillAsked.current = backfill;
    // Only an explicit `older: true` read consumes `olderAsked` for this version: a plain tail probe can be a no-op
    // when collapsed tool rows already exceed WINDOW_LEAD_ROWS, leaving visible-only fill to ask with `older: true`.
    const askedVersion = facts?.version;
    const again = (): DesktopTranscriptMove | null => {
      const { backfill: id } = wants.current;
      return id === null || pendingReaderPlace(pane, sessionId)
        ? null
        : { kind: 'read', first: id, last: id, end: true };
    };
    const read = move(
      { kind: 'read', first: initialBackfillId, last: initialBackfillId, end: true },
      (served, cut) => {
        // A pane that no longer wants the page is not told of it: it asks anew when it does.
        if (cut || (served === null && again())) setFailed({ sessionId, place: null, version: askedVersion, cut });
      },
      again
    );
    if (read) {
      if (agentMode) trackOlderRead(read);
      else trackOlder(read);
    }
  }, [
    agentMode,
    backfill,
    initialBackfillId,
    live,
    move,
    pane,
    sessionId,
    facts?.version,
    trackOlder,
    trackOlderRead,
    versionKey,
  ]);
  // The window around a record the pane is to open at and has no rows of, asked whether or not the session is followed
  // now: a place nothing asks for would hold the pane's entry for good.
  const wanted = opening && detached && facts ? opening.position : '';
  const version = facts?.version;
  const asked = useRef({ sessionId, version });
  asked.current = { sessionId, version };
  // The one read around the record, as it was answered: the window it was asked of. Every answer ends the wait for the
  // record. Served, its rows are in the window the session's next state shows; a state of another window that still
  // shows none of them, or a refusal over the window asked (a session not followed is refused), says the record is not
  // to be reached here, and the reader is at the end. Unanswered, the reader is at the end with a Retry. Cut, it is no
  // answer: the place is kept, and read around again once the link is back. A pane hidden meanwhile waits for none: the
  // place is kept, and read around anew when the pane is shown again.
  const answered = useRef<{ sessionId: string; position: string; version: number | undefined } | null>(null);
  const [cutReads, setCutReads] = useState(0);
  const hides = useRef(0);
  if (!active) hides.current += 1;
  // biome-ignore lint/correctness/useExhaustiveDependencies: a cut read is asked again.
  useEffect(() => {
    if (!wanted || !active) {
      answered.current = null;
      return;
    }
    const before = answered.current;
    if (before && before.sessionId === sessionId && before.position === wanted) {
      if (before.version !== version && pendingReaderPlace(pane, sessionId)?.position === wanted)
        voidReaderPlace(pane, sessionId);
      return;
    }
    let left = false;
    let stopWaiting = (): void => undefined;
    const place = { kind: 'at', position: wanted } as const;
    const visit = hides.current;
    const told = (served: boolean | null, cut: boolean): void => {
      if (hides.current !== visit) return;
      if (cut) {
        if (!left) stopWaiting = whenRemoteLinkSettled(() => setCutReads((count) => count + 1));
        return;
      }
      const now = asked.current;
      if (now.sessionId !== sessionId) return;
      const place = pendingReaderPlace(pane, sessionId);
      if (place?.position !== wanted) return;
      // Unanswered: the reader is at the end of the rows in hand until Retry opens the place again.
      if (served === null) {
        setFailed({ sessionId, place, version: now.version });
        voidReaderPlace(pane, sessionId);
      } else if (!served && now.version === version) voidReaderPlace(pane, sessionId);
      else answered.current = { sessionId, position: wanted, version };
    };
    move(place, told, () => (hides.current === visit && wants.current.at === wanted ? place : null));
    return () => {
      left = true;
      stopWaiting();
    };
  }, [active, cutReads, move, pane, sessionId, version, wanted]);
  const lost = detached && !opening ? (reader?.position ?? '') : '';
  const placing = opening !== null;
  // Non-urgent older-page frames wait for `scheduleLayoutFrame` in the lane store while `moveTranscriptWindow` settles
  // at once; hold `olderReading` until that newer window version commits so reveal does not fire on the stale frame.
  const storeVersion =
    active && sessionId && facts && atTail && !opening && !historyActive && hasOlder === true
      ? (defaultSessionLaneStore.get(sessionId) as { transcriptWindowVersion?: unknown } | null)
          ?.transcriptWindowVersion
      : undefined;
  const windowVersionPending = typeof storeVersion === 'number' && storeVersion !== facts?.version;
  const [olderCappedKey, setOlderCappedKey] = useState('');
  const latestRef = useRef({ sessionId, versionKey, hasOlder });
  latestRef.current = { sessionId, versionKey, hasOlder };
  wants.current = {
    backfill: initialBackfillId,
    at: wanted,
    page: active && !opening && hasOlder === true ? versionKey : '',
  };
  const noteOlderSettled = useCallback(
    (served: boolean | null, cut: boolean, askedKey: string, askedVersion: number | undefined) => {
      const now = latestRef.current;
      if (served === null || cut) {
        if (cut || wants.current.page === askedKey)
          setFailed({ sessionId: now.sessionId, place: null, version: askedVersion, cut });
        return;
      }
      if (!served || now.versionKey !== askedKey || now.hasOlder !== true) return;
      const latestStoreVersion = (
        defaultSessionLaneStore.get(now.sessionId) as { transcriptWindowVersion?: unknown } | null
      )?.transcriptWindowVersion;
      if (typeof latestStoreVersion === 'number' && latestStoreVersion !== askedVersion) return;
      setOlderCappedKey(askedKey);
    },
    []
  );
  const atEnd = following && !historyActive;
  /** Asks by name for the page above the rows shown, from where the reader is. */
  const askOlder = useCallback(
    (place: { readonly first: string; readonly last: string; readonly end?: boolean }): void => {
      olderAsked.current = versionKey;
      const askedKey = versionKey;
      const askedVersion = facts?.version;
      const again = (): DesktopTranscriptMove | null => {
        if (wants.current.page !== askedKey) return null;
        const { first, last, end } = viewed.current;
        return { kind: 'read', ...(first ? { first, last, ...(end ? { end } : {}) } : place), older: true };
      };
      const read = move(
        { kind: 'read', ...place, older: true },
        (served, cut) => noteOlderSettled(served, cut, askedKey, askedVersion),
        again
      );
      if (read) trackOlderRead(read);
    },
    [facts?.version, move, noteOlderSettled, trackOlderRead, versionKey]
  );
  const requestEarlier = useCallback(() => {
    if (
      !agentMode ||
      !active ||
      !sessionId ||
      !facts ||
      opening ||
      hasOlder !== true ||
      windowVersionPending ||
      pendingReaderPlace(pane, sessionId) ||
      !window.mixdogDesktop?.moveTranscriptWindow
    )
      return;
    if (olderInFlight.current.count > 0 || olderAsked.current === versionKey) return;
    // Report only the reader's real single-edge position rather than first..last of the whole stretch so keptNear keeps
    // held rows within WINDOW_VIEW_MAX_ROWS.
    const anchor = atEnd ? items.at(-1)?.id : items[0]?.id;
    if (anchor === undefined || anchor === null) return;
    askOlder({ first: String(anchor), last: String(anchor), ...(atEnd ? { end: true } : {}) });
  }, [
    active,
    agentMode,
    askOlder,
    atEnd,
    facts,
    hasOlder,
    items,
    opening,
    pane,
    sessionId,
    versionKey,
    windowVersionPending,
  ]);
  const readerAt = useCallback(
    (first: string, last: string, older?: boolean) => {
      // A pane still to be put at its place is not where its reader is: it tells nothing.
      if (placing) return;
      // A reader who moves over rows the window let go has it read around the record the reader is on.
      if (lost) {
        move({ kind: 'at', position: lost });
        return;
      }
      viewed.current = { sessionId, first, last, end: following };
      const olderDue =
        older === true &&
        hasOlder === true &&
        !windowVersionPending &&
        olderInFlight.current.count === 0 &&
        olderAsked.current !== versionKey;
      // A coding pane pages by rows, but one its rows do not fill (`older`: folded tool runs are many records in a short
      // row) asks for the page above by name, as a bot room does: the window's row lead may already be met.
      if (!agentMode && !olderDue) {
        if (older !== true) move({ kind: 'read', first, last, ...(following ? { end: true } : {}) });
        return;
      }
      if (olderDue) askOlder({ first, last, ...(following ? { end: true } : {}) });
      else move({ kind: 'read', first, last, ...(following ? { end: true } : {}) });
    },
    [agentMode, askOlder, following, hasOlder, lost, move, placing, sessionId, versionKey, windowVersionPending]
  );
  const resetToLive = useCallback(() => void move({ kind: 'follow' }), [move]);
  const readingOlder = olderReading || backfillOwed || windowVersionPending;
  // A failed page above the tail is over once another window came (its late answer, or any change).
  const failure =
    failed?.sessionId === sessionId && (failed.place !== null || failed.version === facts?.version) ? failed : null;
  const retryHistory = useCallback(() => {
    if (!failure) return;
    setFailed(null);
    // The record is opened again as a jump opens one: the pane leaves the end it was shown at.
    if (failure.place) {
      requestTranscriptJump(sessionId, failure.place.position);
      return;
    }
    olderAsked.current = '';
    // The page itself is asked, for a pane whose rows fill it no less. A hidden pane asks for what it owes on its return.
    const { first, last } = viewed.current;
    if (!active || opening || hasOlder !== true) setRetries((count) => count + 1);
    else if (atEnd && tailAnchor !== null) askOlder({ first: tailAnchor, last: tailAnchor, end: true });
    else if (first) askOlder({ first, last });
    else if (items[0]?.id != null) askOlder({ first: String(items[0].id), last: String(items[0].id) });
  }, [active, askOlder, atEnd, failure, hasOlder, items, opening, sessionId, tailAnchor]);
  // A page owed is asked again by itself on a return. A place is not: its reader is at the end by then, and is not moved.
  useEffect(() => {
    if (!failure || failure.place) return undefined;
    return failure.cut ? whenRemoteLinkSettled(retryHistory) : subscribeRemoteReturn(retryHistory);
  }, [failure, retryHistory]);
  return {
    items,
    hasOlder,
    hasNewer,
    /** The rows shown begin with the conversation's first item. */
    atStart,
    // A read's end is a change too: a pane that still does not fill asks again once the read it waited on is answered.
    revision: `${facts?.version ?? 0}:${items.length}:${String(hasOlder)}:${String(historyActive)}:${String(readingOlder)}:${retries}`,
    historyActive,
    /** A read of older rows is out and unanswered: its page would land above the rows shown. */
    olderReading: readingOlder,
    /** The rows around a record the pane is to open at are read: the window holds none of them yet. */
    aroundReading: wanted !== '',
    olderCapped: agentMode && hasOlder === true && olderCappedKey === versionKey,
    requestEarlier: agentMode ? requestEarlier : noRequest,
    requestLater: noRequest,
    readerAt,
    resetToLive,
    /** A read the visit waited on failed or went unanswered: the rows in hand are shown, and `retryHistory` asks again. */
    historyFailed: failure !== null && !failure.cut,
    retryHistory,
  };
}

const EMPTY_ITEMS: readonly never[] = [];

const noRequest = (): void => undefined;

function useLegacyTranscriptWindow<T extends { readonly id?: unknown }>(
  sessionId: string,
  liveItems: readonly T[],
  liveHasOlder: boolean | undefined,
  following: boolean,
  liveWindowStart?: string,
  liveGeneration?: number
) {
  const liveRef = useRef({ items: liveItems, hasOlder: liveHasOlder === true });
  liveRef.current = { items: liveItems, hasOlder: liveHasOlder === true };
  const [paged, changed] = useReducer((count: number) => count + 1, 0);
  const pagerRef = useRef<TranscriptHistoryPager<T> | null>(null);
  if (!pagerRef.current || pagerRef.current.sessionId !== sessionId) {
    pagerRef.current?.dispose();
    pagerRef.current = new TranscriptHistoryPager<T>(
      sessionId,
      () => window.mixdogDesktop?.readTranscriptHistory,
      () => liveRef.current,
      changed
    );
  }
  const pager = pagerRef.current;
  useEffect(() => () => pager.dispose(), [pager]);
  const exhaustedRef = useRef<() => void>(() => undefined);
  const [olderReading, trackOlder] = useOlderReads(sessionId);
  const growWindow = useTranscriptHistory(
    sessionId,
    liveItems.length,
    liveHasOlder,
    liveWindowStart,
    () => exhaustedRef.current(),
    liveGeneration,
    trackOlder
  );
  // A reset made another window of the live tail: rows read by position above the old one are not above this one.
  const generationRef = useRef(liveGeneration);
  if (generationRef.current !== liveGeneration) {
    generationRef.current = liveGeneration;
    pager.forget();
  }
  // A window that holds no row while older history exists (a rewind above it took all it held) has no pane to measure and
  // no row to scroll: it asks for its page as it is, each window it is (a page that brought no row is another).
  const empty = sessionId !== '' && liveItems.length === 0 && liveHasOlder === true;
  const emptyWindow = empty ? `${liveGeneration ?? ''}\n${liveWindowStart ?? ''}` : '';
  const [emptyAsked, setEmptyAsked] = useState({ sessionId, window: '' });
  useEffect(() => {
    if (!emptyWindow) return;
    growWindow();
    setEmptyAsked({ sessionId, window: emptyWindow });
  }, [emptyWindow, growWindow, sessionId]);
  // That page is all the pane can show: it is out from the render that owes it, and its rows are on their way while the
  // lane store holds them for a later frame (session-lane-store.ts).
  const emptyOwed =
    emptyWindow !== '' &&
    (emptyAsked.sessionId !== sessionId || emptyAsked.window !== emptyWindow) &&
    Boolean(window.mixdogDesktop?.prefetchSession);
  const storedItems = empty ? (defaultSessionLaneStore.get(sessionId) as { items?: unknown } | null)?.items : undefined;
  const emptyLanding = Array.isArray(storedItems) && storedItems.length > 0;
  const followingRef = useRef(following);
  followingRef.current = following;
  useEffect(() => {
    if (following) void pager.atBottom();
  }, [following, pager]);
  const requestEarlier = useCallback(() => {
    if (!sessionId) return;
    // A host that predates `transcriptHasOlder` or cannot read by position
    // grows the session's window.
    if (liveHasOlder === undefined || pager.unsupported) {
      growWindow();
      return;
    }
    const settle = (outcome: TranscriptPagingOutcome): void => {
      if (pager.window) return;
      if (outcome === 'unsupported') growWindow();
      // The window the page was asked for, not the rows held now.
      else if (outcome === 'moved') growWindow(pager.movedFrom);
    };
    // A reader still following the tail (a short first window filling the
    // pane) grows the session's window; past the core's view, rows are read
    // by position above the live tail.
    if (followingRef.current && !pager.window) {
      if (growWindow() === 'exhausted') trackOlder(pager.earlier(true).then(settle));
      return;
    }
    trackOlder(pager.earlier().then(settle));
  }, [growWindow, liveHasOlder, pager, sessionId, trackOlder]);
  exhaustedRef.current = requestEarlier;
  const requestLater = useCallback(() => {
    void pager.later();
  }, [pager]);
  const resetToLive = useCallback(() => {
    pager.toLive();
  }, [pager]);
  const held = pager.window;
  const tail = pager.tail();
  const items = held ? held.items : tail.items;
  const tailHasOlder = tail.items === liveItems ? liveHasOlder : tail.hasOlder;
  const hasOlder = held ? held.hasOlder : tailHasOlder;
  const hasNewer = held?.hasNewer === true;
  return {
    items,
    hasOlder,
    hasNewer,
    atStart: hasOlder === false,
    /** Changes whenever what a paging decision reads does: the rows shown, where the live window begins, whether older rows
     *  exist, a positional page (useTranscriptHistoryFill decides again at each). */
    revision: `${paged}:${items.length}:${liveItems.length}:${liveWindowStart ?? ''}:${liveGeneration ?? ''}:${String(hasOlder)}`,
    historyActive: held !== null,
    /** A read of older rows is out and unanswered: its page would land above the rows shown. */
    olderReading: olderReading || (held === null && (emptyOwed || emptyLanding)),
    aroundReading: false,
    olderCapped: false,
    requestEarlier,
    requestLater,
    /** A window read by scroll offsets has no reader's position to follow. */
    readerAt: null,
    resetToLive,
    historyFailed: false,
    retryHistory: noRequest,
  };
}

/** Grows the window by a page from the rows held now, or (a number) from that many rows. 'exhausted': the host had nothing older
 *  to add where the window begins now, and `onExhausted` is told when a page finds that. `windowStart` is where the window begins
 *  (`transcriptWindowStart`); a host that names none is measured by the rows it holds.
 *
 *  One request is out per window start (`PageRequest`). Whether it still stands is decided from the window held each time the
 *  question is asked: here, and whenever the window published changes. */
export function useTranscriptHistory(
  sessionId: string,
  itemCount: number,
  hasOlder?: boolean,
  windowStart?: string,
  onExhausted?: () => void,
  /** The window's generation (`transcriptGeneration`). */
  generation?: number,
  /** Told of each read asked of the host, which settles when the host answers or fails. */
  onRead?: (read: Promise<unknown>) => void
): (heldRows?: unknown) => 'exhausted' | undefined {
  const facts: WindowFacts = {
    start: windowStart ?? itemCount,
    generation,
    count: itemCount,
    history: transcriptHistoryOf({ transcriptHasOlder: hasOlder }),
  };
  const factsRef = useRef(facts);
  factsRef.current = facts;
  const exhaustedRef = useRef(onExhausted);
  exhaustedRef.current = onExhausted;
  const readRef = useRef(onRead);
  readRef.current = onRead;
  const pagingRef = useRef(newPaging(sessionId));
  if (pagingRef.current.sessionId !== sessionId) pagingRef.current = newPaging(sessionId);
  // The page's window may be published before or after its read is acknowledged: the request, and the background-read hold
  // with it, end on the window held, in either order.
  // biome-ignore lint/correctness/useExhaustiveDependencies: the window's facts are the trigger; they are read through the ref
  useEffect(() => {
    standing(pagingRef.current, factsRef.current);
  }, [facts.start, facts.generation, facts.count, facts.history]);
  // Leaving the session (or unmounting) ends the request.
  // biome-ignore lint/correctness/useExhaustiveDependencies: sessionId is the trigger; the paging it owns is read at setup
  useEffect(() => {
    const paging = pagingRef.current;
    return () => {
      if (paging.request) endRequest(paging, paging.request);
    };
  }, [sessionId]);
  return useCallback(
    (heldRows?: unknown) => {
      const prefetch = window.mixdogDesktop?.prefetchSession;
      const paging = pagingRef.current;
      if (!sessionId || !prefetch) return undefined;
      const held = factsRef.current;
      const out = standing(paging, held);
      if (out) return out.outcome === 'none' ? 'exhausted' : undefined;
      const tail = held.history !== 'unknown';
      // A click handler hands its event here: only a number names the rows a window is grown from.
      const count = typeof heldRows === 'number' ? heldRows : held.count;
      const limit = tail
        ? nextTranscriptTailLimit(count, held.history === 'older')
        : nextTranscriptHistoryLimit(count, paging.limit);
      if (limit === null) return undefined;
      // Background tool-output reads hold off while the page is on its way.
      const request: PageRequest = {
        at: held.start,
        generation: held.generation,
        limit,
        outcome: 'open',
        release: noteHistoryPageRequest(),
      };
      paging.request = request;
      const read = Promise.resolve().then(() => prefetch(sessionId, limit));
      readRef.current?.(read);
      void read.then(
        (accepted) => {
          if (pagingRef.current !== paging) return;
          if (accepted === true) {
            // The page is on its way, or here already: the window held says which (`standing`).
            if (!tail) paging.limit = limit;
            return;
          }
          // The request ended with its window meanwhile: its answer is about a window no longer held.
          if (paging.request !== request) return;
          if (!tail || accepted !== false) return endRequest(paging, request);
          // `false` from a tail host: nothing older could join the window where it begins.
          request.release();
          request.outcome = 'none';
          exhaustedRef.current?.();
        },
        // Read-only failures remain retryable on the next boundary gesture.
        () => endRequest(paging, request)
      );
      return undefined;
    },
    [sessionId]
  );
}

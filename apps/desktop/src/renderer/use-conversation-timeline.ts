import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { TranscriptEntryWait } from '../shared/transcript-read-diagnostics';
import { itemPlacesById, type PendingPromptItem } from './conversation-prompt-items';
import { useMobileRemoteSurface } from './mobile-surface';
import { transcriptTurnKeys } from './renderer-logic.mjs';
import type { ConversationView } from './desktop-snapshot-store';
import type { TranscriptItem } from './desktop-types';
import { commandActivityStartedAt, commandShowsActivity } from './transcript-status';
import { useConversationFollowEffects } from './use-conversation-follow-effects';
import { groupSteps, type TranscriptRowModel, type TurnWorkRow } from './transcript-rows';
import { cardsWithCallsAbove, placeOfFirstRecord, useTranscriptRows } from './use-conversation-rows';
import type { ConversationTranscriptSource } from './use-conversation-transcript-source';
import type { ConversationViewport } from './use-conversation-viewport';
import { TRANSCRIPT_HISTORY_TOP_PX, useTranscriptHistoryFill } from './use-transcript-history';
import { transcriptScrollExtent, scrollMetrics } from './use-transcript-follow';
import { NOTIFICATION_JUMP_LATEST_EVENT } from './use-push-notification-navigation';
import { bodyPendingInView, useTranscriptReveal } from './use-transcript-reveal';
import { reportPaneEntry } from './session-read-diagnostics';
import { useEntryOnScreen } from './use-session-entry-trace';
import { TRANSCRIPT_READ_TIMEOUT_MS } from '../shared/transcript-read-policy';
import { useSurfaceActive } from './surface-activity';
import { usePanePresentation } from './pane-presentation';
import {
  openReaderPlace,
  owedReaderPlace,
  pendingReaderPlace,
  placeOffRows,
  readerPlace,
  readerRows,
  rowOfPlace,
  useReaderPane,
  useReaderPlaceVersion,
  voidReaderPlace,
} from './transcript-list-reader-place';
import { useTranscriptJump, waitingTranscriptJump } from './transcript-jump';
import { chooseWork } from './chosen-work';

const idOf = (item: { id?: unknown } | undefined | null): string | undefined =>
  item?.id === undefined || item.id === null ? undefined : String(item.id);
const singleItem = (row: TranscriptRowModel | undefined) => (row && 'item' in row ? row.item : undefined);
const firstItemId = (row: TranscriptRowModel | undefined): string | undefined => {
  if (row?._tag === 'TurnWork') return firstItemId(row.rows[0]);
  return idOf(row?._tag === 'ToolActivity' ? groupSteps(row)[0] : singleItem(row));
};
const lastItemId = (row: TranscriptRowModel | undefined): string | undefined => {
  // Open, its rows stand under it and say for themselves.
  if (row?._tag === 'TurnWork') return lastItemId(row.open ? row.rows[0] : row.rows.at(-1));
  return idOf(row?._tag === 'ToolActivity' ? groupSteps(row).at(-1) : singleItem(row));
};

/** The ids of the first and last transcript items in the reader's view: the rows the viewport crosses where it is
 *  scrolled to now (the list's own sizes say which; the rows it draws follow a frame later), from the first row downward
 *  and the last row upward to one that shows an item. */
function readerItems(root: HTMLElement, rows: readonly TranscriptRowModel[]): { first: string; last: string } | null {
  const view = readerRows(root);
  if (!view) return null;
  let first: string | undefined;
  for (let index = view.from; index < rows.length && first === undefined; index += 1) first = firstItemId(rows[index]);
  let last: string | undefined;
  for (let index = view.to; index >= 0 && last === undefined; index -= 1) last = lastItemId(rows[index]);
  return first !== undefined && last !== undefined ? { first, last } : null;
}

/** How long a visit with records in hand or a history read out stays unshown before its waits are written to the
 *  diagnostics file, once. It only observes: nothing is shown by it. */
export const TRANSCRIPT_ENTRY_REPORT_MS = 5_000;

/** What the timeline's own state holds an unshown visit on, for its diagnostic. */
interface EntryHolds {
  preview: boolean;
  listHeld: boolean;
  placePending: boolean;
  listShown: boolean;
  populated: boolean;
  readOlder: boolean;
  readAround: boolean;
}

function entryWaits(holds: EntryHolds, sampled: readonly TranscriptEntryWait[] | null): TranscriptEntryWait[] {
  const found: [boolean, TranscriptEntryWait][] = [
    [holds.preview, 'preview'],
    [holds.listHeld, 'list-held'],
    [holds.placePending, 'reader-place'],
    [!holds.listShown && !holds.listHeld && !holds.placePending, 'list-unmounted'],
    [holds.readOlder, 'read-older'],
    [holds.readAround, 'read-around'],
    [holds.populated && !holds.preview && sampled === null, 'not-sampled'],
  ];
  const waits = new Set(found.filter(([holdsIt]) => holdsIt).map(([, wait]) => wait));
  for (const wait of sampled ?? []) waits.add(wait);
  return [...waits];
}

/** The virtual timeline for one pane: its rows, the entry reveal, the
 *  history fill of a short first window, and follow re-arming. */
export function useConversationTimeline({
  view,
  source,
  sessionKey,
  draftMode,
  snapshot,
  pendingItems,
  steerItems,
  optimisticActivityStartedAt,
  room,
  agentMode = false,
  listHeld = false,
  onEntryRevealed,
  onEntryStalled,
  onTranscriptHiddenChange,
}: {
  view: Pick<ConversationViewport, 'viewport' | 'content' | 'scrollToEndRef'> & {
    follow: Omit<ConversationViewport['follow'], 'setHasNewer'> & {
      setHasNewer?: ConversationViewport['follow']['setHasNewer'];
    };
  };
  source: Pick<
    ConversationTranscriptSource,
    | 'transcriptIdentity'
    | 'settledItems'
    | 'liveSettledItems'
    | 'settledRowItems'
    | 'activeStreamingTail'
    | 'showTranscriptTimeline'
    | 'requestEarlierTranscript'
    | 'transcriptReaderAt'
    | 'resetTranscriptToLive'
    | 'transcriptHistoryRevision'
    | 'transcriptOlderReading'
    | 'transcriptAroundReading'
  > & {
    transcriptOlderCapped?: boolean;
    transcriptHasOlder?: boolean;
    transcriptHasNewer?: boolean;
    transcriptHistoryFailed?: boolean;
    streamingThought?: TranscriptItem | null;
  };
  sessionKey: string;
  draftMode: boolean;
  snapshot: ConversationView;
  pendingItems: PendingPromptItem[];
  /** Messages sent while the turn runs that the model has not read yet. */
  steerItems?: PendingPromptItem[];
  optimisticActivityStartedAt: number;
  /** A group room: the live band is its typing slot (use-conversation-rows.ts). */
  room?: boolean;
  /** An agent chat or bot room: hidden tool/thinking rows take zero height, so older
   *  history paging must follow visible viewport fill rather than raw row counts. */
  agentMode?: boolean;
  /** The list is not mounted yet (held behind the cover until the lane arrives): the
   *  reveal and the entry record start only once it is. */
  listHeld?: boolean;
  onEntryRevealed?: (sessionKey: string) => void;
  /** The entry, its records in hand, stayed unshown with no read out for `TRANSCRIPT_READ_TIMEOUT_MS`: its failure path
   *  (the pane offers Retry). Nothing is shown by it. */
  onEntryStalled?: (sessionKey: string) => void;
  onTranscriptHiddenChange?: (hidden: boolean) => void;
}) {
  const { viewport, content, follow, scrollToEndRef } = view;
  const { liveSettledItems, requestEarlierTranscript, resetTranscriptToLive } = source;
  const identity = source.transcriptIdentity.current;
  const liveItem = source.activeStreamingTail;
  const showTimeline = source.showTranscriptTimeline;
  const { following, hasScrollGesture, resume: resumeFollow, arm: armFollow, setHasNewer } = follow;
  const phone = useMobileRemoteSurface();
  const readerAt = source.transcriptReaderAt;
  const version = typeof snapshot.transcriptWindowVersion === 'number' ? snapshot.transcriptWindowVersion : undefined;
  const generation = snapshot.transcriptGeneration;
  const visit = usePanePresentation().visit;
  // What the phone stored of its last view stands in for the PC's own state (remote-stored-view.ts).
  const stored = snapshot.transcriptStored === true;
  const frame = { items: source.settledItems, identity, visit, generation, version, stored };
  const shown = useRef<(typeof frame & { first: string }) | null>(null);
  const previous = shown.current;
  const head = idOf(frame.items[0]);
  const tail = idOf(frame.items.at(-1));
  // A reread, or the snapshot the core sends a reader too far behind its feed, holds the newest records alone and may drop
  // even the first record on screen (a page can fold into one tool row). Reuse just the missing prefix, before projecting
  // rows, so a partly held tool group stays whole and new replies still arrive.
  const overlap =
    following &&
    readerAt &&
    previous?.identity === identity &&
    previous.visit === visit &&
    (previous.generation === generation || previous.stored) &&
    previous.version !== version &&
    !listHeld &&
    showTimeline &&
    frame.items === liveSettledItems &&
    source.transcriptHasOlder &&
    !source.transcriptAroundReading &&
    !source.transcriptHistoryFailed &&
    !source.transcriptOlderCapped &&
    head !== undefined &&
    tail !== undefined
      ? placeOfFirstRecord(previous.items, frame.items[0] as TranscriptItem)
      : undefined;
  const { at: joinAt = 0, calls: joinCalls = 0 } = overlap ?? {};
  const gap =
    previous !== null &&
    overlap !== undefined &&
    joinAt + (joinCalls > 0 ? 1 : 0) > (itemPlacesById(previous.items).get(previous.first) ?? Infinity);
  // The retained prefix fills the pane, so the ordinary extent check cannot ask for this page. Release on a
  // refused or exhausted read (same window, no read outstanding) just as for a cold entry.
  const [asked, setAsked] = useState('');
  const page = `${identity}\n${visit}\n${version}`;
  const ask = gap && !source.transcriptOlderReading && asked !== page;
  useLayoutEffect(() => {
    if (!ask || !readerAt || tail === undefined) return;
    setAsked(page);
    readerAt(tail, tail, true);
  }, [ask, page, readerAt, tail]);
  const retained = gap && (ask || source.transcriptOlderReading) ? previous.items : null;
  const { settledItems, settledRowItems } = useMemo(() => {
    if (!retained) return { settledItems: source.settledItems, settledRowItems: source.settledRowItems };
    const above = retained.slice(0, joinAt);
    const card = retained[joinAt];
    const under = (items: readonly TranscriptItem[]): TranscriptItem[] => {
      const [first, ...rest] = items;
      return card && first && joinCalls > 0
        ? [...above, ...cardsWithCallsAbove(card, joinCalls, first), ...rest]
        : above.concat(items);
    };
    const items = under(source.settledItems);
    return {
      settledItems: items,
      settledRowItems: source.settledRowItems === source.settledItems ? items : under(source.settledRowItems),
    };
  }, [retained, joinAt, joinCalls, source.settledItems, source.settledRowItems]);
  // The state's own turn keys are the live rows': a history window, or rows read above the live ones, makes its own.
  const ownTurnKeys = settledItems === liveSettledItems ? snapshot.transcriptTurnKeys : undefined;
  const { settledTurnKeys, transcriptRows, turnPastEnd, pastLastEnd, turnSettled, trailingCheckpointShown } =
    useTranscriptRows({
      identity,
      sessionKey,
      settledItems,
      liveSettledItems,
      settledRowItems,
      failedTurnKeys: snapshot.failedTurnKeys,
      precomputedTurnKeys: ownTurnKeys,
      pendingItems,
      steerItems,
      liveItem,
      liveThought: source.streamingThought,
      busy: snapshot.busy,
      commandBusy: snapshot.commandBusy,
      commandActivityVisible: commandShowsActivity(snapshot),
      commandActivityStartedAt: commandActivityStartedAt(snapshot),
      optimisticActivityStartedAt,
      room,
      following,
      footerFollowsCards: !agentMode,
      bandRest: !agentMode && !source.transcriptHasNewer,
    });
  const liveTurnKeys = useMemo(() => {
    if (settledItems === liveSettledItems) return settledTurnKeys;
    const stated = snapshot.transcriptTurnKeys;
    return Array.isArray(stated) && stated.length === liveSettledItems.length
      ? (stated as string[])
      : (transcriptTurnKeys(liveSettledItems) as string[]);
  }, [liveSettledItems, settledItems, settledTurnKeys, snapshot.transcriptTurnKeys]);
  // A reader handed a place off the end (a return, a record opened from outside) is shown no list until the rows
  // hold that place's record: the list mounts once, over the rows its reader is put on. A list already mounted stays.
  const pane = useReaderPane();
  const presentation = usePanePresentation();
  useReaderPlaceVersion();
  const opening = draftMode ? null : pendingReaderPlace(pane, sessionKey);
  const placedRows = !opening || rowOfPlace(transcriptRows, opening) >= 0;
  // A record the reader is taken to behind a turn's line has it opened; one they stood at stays folded, as it is now.
  // The rows behind a line are read as they were cut: calls after a question stand behind another line than those before.
  const behindLine = useMemo(() => {
    if (placedRows || opening?.top !== 'center') return undefined;
    const shut = transcriptRows.filter((row): row is TurnWorkRow => row._tag === 'TurnWork' && !row.open);
    const behind = shut.flatMap((line) => line.rows);
    const row = behind[rowOfPlace(behind, opening)];
    return row && shut.find((line) => line.rows.includes(row));
  }, [opening, placedRows, transcriptRows]);
  useLayoutEffect(() => {
    if (behindLine) chooseWork(behindLine.rows.map(({ key }) => [key, true]));
  }, [behindLine]);
  // A place whose record is held and shows no row (a record the rows hide) puts its reader on the first row after it,
  // or at the end when none follows: it is not waited on. A window paged by scroll offsets reads nothing around a record
  // (no `transcriptReaderAt`, no read around out): a record its rows do not hold is not reached, and the reader is at the
  // end. A stored preview waits for the lane, whose window may read it.
  const unreached =
    !source.transcriptReaderAt && !source.transcriptAroundReading && snapshot.transcriptPreview !== true ? 'end' : null;
  const offRows =
    opening && !placedRows && !behindLine && !listHeld
      ? (placeOffRows(transcriptRows, settledItems, opening) ?? unreached)
      : null;
  useLayoutEffect(() => {
    if (offRows === 'end') voidReaderPlace(pane, sessionKey);
    else if (offRows) openReaderPlace(pane, sessionKey, offRows);
  }, [offRows, pane, sessionKey]);
  // A place whose record the history no longer holds is let go (use-transcript-history.ts): its reader is at the end.
  const wasOpening = useRef(false);
  useLayoutEffect(() => {
    const voided = wasOpening.current && !opening && readerPlace(pane, sessionKey) === null;
    wasOpening.current = opening !== null;
    if (voided) armFollow();
  });
  const draft = draftMode || sessionKey === 'new-task';
  const listMounted = useRef('');
  if (!showTimeline || listHeld) listMounted.current = '';
  else if (placedRows) listMounted.current = identity;
  const transcriptListShown = showTimeline && !listHeld && listMounted.current === identity;
  const timelineVisit = `${identity}\n${presentation.visit}`;
  // A visit that opens its reader on a record the kept rows hold no row of (a search hit in a kept session) puts it
  // nowhere they show: the timeline is covered for that visit until the record is read and its reader placed on it. The
  // jump that brings the visit is taken in its first commit's layout (`useTranscriptJump`), so it is read here as well.
  const placeEntry = useRef({ visit: '', away: false });
  if (placeEntry.current.visit !== timelineVisit) {
    const jumpAt = draft ? undefined : waitingTranscriptJump(sessionKey);
    const entryPlace = opening ?? (jumpAt ? { position: jumpAt, top: 'center' as const } : null);
    placeEntry.current = {
      visit: timelineVisit,
      away: entryPlace !== null && rowOfPlace(transcriptRows, entryPlace) < 0,
    };
  }
  const authoritative = snapshot.transcriptPreview !== true;
  const showable = authoritative || stored;
  const populated = transcriptListShown && transcriptRows.length > 0;
  // The visit waits for what would move its rows once shown, whether the pane still shows the conversation it leaves or
  // has put this one's loading state up: a place the rows cannot reach yet while bodies in view or below it are still
  // to parse (owed: put again as they land; the list parses those rows in the entry's commit).
  const readerPlaced = useCallback(() => {
    if (pendingReaderPlace(pane, sessionKey) !== null) return false;
    if (!owedReaderPlace(pane, sessionKey)) return true;
    const root = viewport.current;
    const space = content.current;
    return !root || !space || !bodyPendingInView(root, space, true);
  }, [content, pane, sessionKey, viewport]);
  const revision = source.transcriptHistoryRevision;
  const rowsRef = useRef(transcriptRows);
  rowsRef.current = transcriptRows;
  const fillRequestEarlier = useCallback(() => {
    if (!readerAt) {
      requestEarlierTranscript();
      return;
    }
    const root = viewport.current;
    const at = root ? readerItems(root, rowsRef.current) : null;
    if (at) readerAt(at.first, at.last, true);
    else requestEarlierTranscript();
  }, [readerAt, requestEarlierTranscript, viewport]);
  // A short first window (down to 8 huge rows) may not fill the pane, and
  // with nothing to scroll the top threshold is never crossed. A positioned
  // window counts records, and its rows fold many of them (a run of tool calls;
  // in bot rooms hidden tool/thinking rows take zero height), so it fills by
  // the viewport's extent. An entry is shown once its rows fill the view (or none
  // are left above); a later page lands above rows shown, under the list's anchor.
  const fillAsking = useTranscriptHistoryFill(viewport, fillRequestEarlier, revision, populated, Boolean(readerAt));
  const revealWaits = useRef<TranscriptEntryWait[] | null>(null);
  // The dock's bands (Files, Git, turn review) are not waited for: each settles on its own read, and one opening, closing
  // or changing height later moves the list's inset under the reader's anchor or followed end (TranscriptList.tsx).
  const toldByReveal = useRef(false);
  const transcriptRevealed = useTranscriptReveal({
    identity,
    visit: presentation.visit,
    enabled: populated,
    // Keep preview rows mounted while hidden, but let only the authoritative transcript complete the visit, or what the phone
    // stored of it: the PC's state then takes its place in the list shown.
    provisional: !showable,
    draft,
    viewport,
    content,
    hasScrollGesture,
    pinned: following,
    placed: readerPlaced,
    waits: revealWaits,
    reentry: placeEntry.current.away ? timelineVisit : null,
    // The rows that fill the view come in pages above the ones in hand: the entry is shown with them.
    growing: Boolean(source.transcriptOlderReading),
    asking: fillAsking,
    onReveal: () => {
      toldByReveal.current = true;
      onEntryRevealed?.(sessionKey);
      onTranscriptHiddenChange?.(false);
    },
  });
  // Keep the end in place while older pages fill the pane. A complete short history starts at the top on every visit. The
  // rows shown stay at the edge they were shown at, whatever is read or let go of meanwhile.
  const shownAtFoot = useRef<{ visit: string; atFoot: boolean } | null>(null);
  let rowsAtFoot = transcriptListShown && following && source.transcriptHasOlder === true;
  if (!populated || !transcriptRevealed) shownAtFoot.current = null;
  else if (shownAtFoot.current?.visit === timelineVisit) rowsAtFoot = shownAtFoot.current.atFoot;
  else shownAtFoot.current = { visit: timelineVisit, atFoot: rowsAtFoot };
  // Only a list's first reveal enters it (TranscriptEnteringContext): a later visit of the list kept mounted puts up rows
  // its reader saw, whose live text goes on revealing from what showed. The list is keyed by its identity, so another
  // identity in between unmounted it and the next one mounts fresh.
  const [shownIdentity, setShownIdentity] = useState('');
  if (shownIdentity !== identity) {
    if (populated && transcriptRevealed) setShownIdentity(identity);
    else if (shownIdentity !== '') setShownIdentity('');
  }
  // A phone entry must show the same complete Markdown constructs as the paced row that takes over.
  const transcriptEntering = !transcriptRevealed && shownIdentity !== identity;
  // No rows to show and no read out that may bring some: the visit is entered as empty. Rows a later read brings are
  // revealed as any.
  const rowless =
    showTimeline &&
    !listHeld &&
    transcriptRows.length === 0 &&
    !source.transcriptOlderReading &&
    !source.transcriptAroundReading;
  const entered = populated ? transcriptRevealed : rowless;
  // Records in hand, whatever rows they project to: the lane's tail, what the window holds for the reader, and the stored
  // records a positioned window holds that draw no row (a tail of waits).
  const heldRecords = typeof snapshot.transcriptHeldRecords === 'number' ? snapshot.transcriptHeldRecords : 0;
  const records = Math.max(liveSettledItems.length, settledItems.length, heldRecords);
  const recordsInHand = records > 0 || transcriptRows.length > 0;
  const holdsNow: EntryHolds = {
    preview: !authoritative,
    listHeld,
    placePending: !placedRows,
    listShown: transcriptListShown,
    populated,
    readOlder: Boolean(source.transcriptOlderReading),
    readAround: Boolean(source.transcriptAroundReading),
  };
  const holds = useRef(holdsNow);
  holds.current = holdsNow;
  const recordsRef = useRef(records);
  recordsRef.current = records;
  // An empty tail can wait on a history page before the first record arrives.
  const surfaceActive = useSurfaceActive();
  const entryVisit = `${sessionKey}\n${visit}`;
  const entryUnshown = !draft && !entered && recordsInHand;
  const watchVisible = useEntryOnScreen() && surfaceActive;
  const observeWait = !draft && !entered && (recordsInHand || holdsNow.readOlder || holdsNow.readAround);
  const entryWatch = useRef({ visit: '', at: 0, reported: false });
  useEffect(() => {
    // Covered, folded or left, the visit is not waited on: shown again, it is counted anew.
    if (!watchVisible) {
      entryWatch.current = { visit: '', at: 0, reported: false };
      return undefined;
    }
    if (!observeWait) return undefined;
    if (entryWatch.current.visit !== entryVisit) {
      entryWatch.current = { visit: entryVisit, at: performance.now(), reported: false };
    }
    const watch = entryWatch.current;
    if (watch.reported) return undefined;
    const timer = setTimeout(
      () => {
        watch.reported = true;
        reportPaneEntry(sessionKey, pane, visit, 'entry-waiting', {
          elapsedMs: performance.now() - watch.at,
          itemCount: recordsRef.current,
          hasLane: authoritative,
          waits: entryWaits(holds.current, revealWaits.current),
        });
      },
      Math.max(0, watch.at + TRANSCRIPT_ENTRY_REPORT_MS - performance.now())
    );
    return () => clearTimeout(timer);
  }, [authoritative, observeWait, entryVisit, pane, sessionKey, watchVisible, visit]);
  // What the entry still waits on when no read is out that may bring it (a stored preview is the lane read's own wait)
  // ends nowhere by itself: past the bound a read has, the entry has failed.
  const entryStalling =
    entryUnshown && authoritative && !listHeld && !source.transcriptOlderReading && !source.transcriptAroundReading;
  // biome-ignore lint/correctness/useExhaustiveDependencies: each visit is waited on anew
  useEffect(() => {
    if (!surfaceActive || !entryStalling || !onEntryStalled) return undefined;
    const timer = setTimeout(() => onEntryStalled(sessionKey), TRANSCRIPT_READ_TIMEOUT_MS);
    return () => clearTimeout(timer);
  }, [entryStalling, entryVisit, onEntryStalled, sessionKey, surfaceActive]);
  // A disabled reveal reads as revealed: rows count as an entry once revealed, and only a lane's that may be shown.
  useLayoutEffect(() => {
    if (showable && entered && !toldByReveal.current) onEntryRevealed?.(sessionKey);
    toldByReveal.current = false;
  }, [showable, entered, onEntryRevealed, sessionKey]);
  useLayoutEffect(() => {
    onTranscriptHiddenChange?.(!transcriptRevealed);
    return () => onTranscriptHiddenChange?.(false);
  }, [onTranscriptHiddenChange, transcriptRevealed]);
  const followedFrame = useRef<typeof frame | null>(null);
  followedFrame.current = following && transcriptRevealed ? frame : null;
  // A row that changes in its place moves nothing the reader reports by: what was on screen is the frame painted last.
  useLayoutEffect(() => {
    const reported = shown.current;
    const now = followedFrame.current;
    if (!retained && reported && now?.identity === reported.identity && now.visit === reported.visit)
      shown.current = { ...now, first: reported.first };
  });
  // A positioned transcript pages by where the reader is: the pane says so on every scroll and whenever the window shown
  // changes; the window decides what that view is near.
  /** Tells the window where the reader is: the rows under the viewport as it stands when this is called, which is where a
   *  scroll arrived when its event is heard. */
  const reportReader = useCallback(() => {
    if (retained) return;
    const root = viewport.current;
    const at = root ? readerItems(root, rowsRef.current) : null;
    shown.current = followedFrame.current && at ? { ...followedFrame.current, first: at.first } : null;
    if (!agentMode) {
      if (at) readerAt?.(at.first, at.last);
      return;
    }
    const position = root ? scrollMetrics(root) : null;
    const askOlder =
      position !== null &&
      ((position.viewportHeight > 0 && position.maxScrollTop < 1) ||
        (!following && position.top <= Math.max(TRANSCRIPT_HISTORY_TOP_PX, position.viewportHeight)));
    if (at) readerAt?.(at.first, at.last, askOlder);
    else if (askOlder) requestEarlierTranscript();
  }, [agentMode, following, readerAt, requestEarlierTranscript, viewport, retained]);
  // Over stored rows nothing is read; where their reader stands is kept for the state that takes their place.
  const storedReader = useRef<string | null>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: the window's revision and the rows' count are the triggers
  useEffect(() => {
    if ((readerAt || stored) && transcriptRevealed) reportReader();
  }, [readerAt, reportReader, revision, stored, transcriptRevealed, transcriptRows.length]);
  useEffect(() => {
    const root = viewport.current;
    if (!stored || !root) return undefined;
    const onScroll = (): void => {
      storedReader.current = readerItems(root, rowsRef.current)?.first ?? null;
    };
    root.addEventListener('scroll', onScroll, { passive: true });
    return () => root.removeEventListener('scroll', onScroll);
  }, [stored, viewport]);
  // A reader on a row the PC's window does not hold any more (the conversation went on) is at its end, as one who enters now.
  useLayoutEffect(() => {
    const at = storedReader.current;
    if (stored || !authoritative || at === null) return;
    storedReader.current = null;
    if (following || itemPlacesById(settledItems).has(at)) return;
    voidReaderPlace(pane, sessionKey);
    resumeFollow();
  }, [authoritative, following, pane, resumeFollow, sessionKey, settledItems, stored]);
  // The find bar's "load earlier": the page above the rows held, wherever the reader is, read through the window as
  // any older page (a positioned window is told the reader stands from the oldest row held down to its view).
  const loadOlderHistory = useCallback(() => {
    if (!readerAt) {
      requestEarlierTranscript();
      return;
    }
    const rows = rowsRef.current;
    let oldest: string | undefined;
    for (let index = 0; index < rows.length && oldest === undefined; index += 1) oldest = firstItemId(rows[index]);
    if (oldest === undefined) return;
    const root = viewport.current;
    const at = root ? readerItems(root, rows) : null;
    readerAt(oldest, at?.last ?? oldest, true);
  }, [readerAt, requestEarlierTranscript, viewport]);
  // The latest reply lives on the live tail: a history window gives way.
  const jumpToLatest = useCallback(() => {
    wasOpening.current = false;
    voidReaderPlace(pane, sessionKey);
    resetTranscriptToLive();
    resumeFollow();
  }, [pane, sessionKey, resetTranscriptToLive, resumeFollow]);
  // A tapped notification for this session lands on its latest reply.
  useEffect(() => {
    if (typeof window === 'undefined') return undefined;
    const onJump = (event: Event) => {
      if ((event as CustomEvent<string>).detail === sessionKey) jumpToLatest();
    };
    window.addEventListener(NOTIFICATION_JUMP_LATEST_EVENT, onJump);
    return () => window.removeEventListener(NOTIFICATION_JUMP_LATEST_EVENT, onJump);
  }, [jumpToLatest, sessionKey]);
  const hasNewer = Boolean(source.transcriptHasNewer);
  useLayoutEffect(() => {
    setHasNewer?.(hasNewer);
  }, [hasNewer, setHasNewer]);
  const windowGeneration =
    typeof snapshot.transcriptGeneration === 'number' ? snapshot.transcriptGeneration : undefined;
  const shouldAnchorTranscriptBottom = useConversationFollowEffects({
    armFollow,
    following,
    hasNewer,
    checkOverflow: transcriptListShown && !opening,
    scrollToEndRef,
    transcriptRows,
    transcriptSessionKey: sessionKey,
    viewport,
    windowGeneration,
  });
  // Take the jump after the entry's arm, once the pane is ready to hold its place.
  useTranscriptJump({ sessionId: draft || listHeld ? '' : sessionKey, leaveTail: follow.pause });
  const olderHistoryCapped =
    agentMode &&
    Boolean(source.transcriptOlderCapped) &&
    (!viewport.current || transcriptScrollExtent(viewport.current).maxScrollTop < 1);
  return {
    /** The turn keys of the rows shown (`source.settledItems`, a history window's while the reader is in one). */
    settledTurnKeys,
    /** The turn keys of the live rows (`source.liveSettledItems`). */
    liveTurnKeys,
    /** What the row renderer reads (useConversationRowRenderer): the rows shown with their own turn keys, the live rows,
     *  and whether the last turn's end stands at their live end with no other turn begun. */
    rowItems: {
      settledItems,
      settledTurnKeys,
      liveItems: liveSettledItems,
      turnSettled: turnSettled && !source.transcriptHasNewer,
      rows: transcriptRows,
    },
    /** What runs is past the last turn's end and has settled no row yet (use-conversation-rows.ts). */
    turnPastEnd,
    /** What runs is past the last turn's end, whether or not it has settled rows since. */
    pastLastEnd,
    /** Whether the trailing card's checkpoint already stood while the session was idle. */
    trailingCheckpointShown,
    transcriptRows,
    transcriptRevealed,
    /** The list has not been revealed yet: its rows are laid out unseen for the first time. */
    transcriptEntering: phone && transcriptEntering ? ('restore' as const) : transcriptEntering,
    /** The list is mounted: its rows hold the place its reader is put at. */
    transcriptListShown,
    /** Underfilled rows sit at the pane's foot while older history is available. */
    rowsAtFoot,
    jumpToLatest,
    loadOlderHistory,
    shouldAnchorTranscriptBottom,
    /** A positioned transcript: tells the window where the reader is; null for a window paged by scroll offsets. */
    reportTranscriptReader: readerAt ? reportReader : null,
    /** Bot room only: older messages lie past the window retention bound with no visible rows filling the pane. */
    olderHistoryCapped,
  };
}

export type ConversationTimeline = ReturnType<typeof useConversationTimeline>;

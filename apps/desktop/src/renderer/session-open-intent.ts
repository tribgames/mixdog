import { createContext, useContext, useEffect, useMemo, useRef } from 'react';
import { defaultSessionLaneStore } from './session-lane-store';
import { requestSessionRead, usesVisibleSessionActivation } from './session-read-request';
import { prepareMarkdownAsts, warmMarkdownWorker } from './markdown-worker-client';
import { transcriptTurnKeys } from './renderer-logic.mjs';
import { settledReplyText } from './transcript-list-markdown-prefetch';
import { transcriptRowHeightStore } from './transcript-row-estimates';
import { projectSettledTranscriptRows, type TranscriptRowModel } from './transcript-rows';
import { readTranscriptVirtualSnapshot, TRANSCRIPT_VIRTUAL_OVERSCAN } from './transcript-virtual-cache';
import { isAgentChatSession } from './agent-chat-mode';
import { getReplyStyle } from './reply-style-store';
import { prefetchTurnChanges } from './turn-changes-model';
import { effectiveToolActivityView } from './tool-activity-expansion';
import { createTurnFolder } from './turn-fold';
import { prefetchTurnReview } from './turn-review-prefetch';
import { subscribeVisibleSessionIds } from './use-visible-sessions';
import { chosenWorkOf } from './chosen-work';

/** The rows a session's first paint mounts when it follows its end: from the
 *  last row back until the viewport is covered, plus the list's overscan.
 *  Sizes are what the list will use (the session's remembered measurements,
 *  else the height store's estimate); the window bounds the pane (width: the
 *  widest it can be, so no narrower estimate mounts a row this leaves out). */
export function rowsMountedAtEnd(sessionId: string, rows: readonly TranscriptRowModel[]): TranscriptRowModel[] {
  const measured = new Map<unknown, number>();
  for (const item of readTranscriptVirtualSnapshot(sessionId)?.measurements ?? []) measured.set(item.key, item.size);
  const store = transcriptRowHeightStore();
  const mounted: TranscriptRowModel[] = [];
  let covered = 0;
  let overscan = 0;
  for (let index = rows.length - 1; index >= 0 && overscan < TRANSCRIPT_VIRTUAL_OVERSCAN; index -= 1) {
    const row = rows[index];
    mounted.push(row);
    if (covered >= window.innerHeight) overscan += 1;
    else covered += measured.get(row.key) ?? store.estimate(row, window.innerWidth, 'coding');
  }
  return mounted;
}

function prepareSessionRows(sessionId: string): void {
  const lane = defaultSessionLaneStore.get(sessionId);
  const items = lane?.items;
  if (!lane || !Array.isArray(items) || items.length === 0) return;
  const turnKeys = transcriptTurnKeys(items) as string[];
  const { rows } = projectSettledTranscriptRows({
    sessionKey: sessionId,
    items,
    turnKeys,
    failedTurns: new Set(lane.failedTurnKeys || []),
  });
  const shown = createTurnFolder()(rows, {
    folds: !isAgentChatSession(sessionId),
    each: getReplyStyle() === 'full' ? effectiveToolActivityView().mode : undefined,
    chosen: new Map(chosenWorkOf(sessionId)),
    waits: false,
  });
  const mounted = rowsMountedAtEnd(sessionId, shown);
  prepareMarkdownAsts(mounted.map(settledReplyText));
  for (const row of mounted) {
    if ((row._tag === 'AssistantPart' || row._tag === 'Error') && row.turnChanges) {
      prefetchTurnChanges(sessionId, row.turnChanges.checkpointId, row.turnChanges.boundary);
    }
  }
  prefetchTurnReview(sessionId, items);
}

interface OpenIntent {
  token: number;
  sessionId: string;
  read: Promise<boolean>;
  ended: boolean;
  confirmed: boolean;
  stopWaiting: (() => void) | null;
  attachWait: (() => void) | null;
  stopWatchingVisibility: (() => void) | null;
}
let intent: OpenIntent | null = null;
let lastToken = 0;

function endIntent(ended: OpenIntent): void {
  ended.ended = true;
  ended.attachWait = null;
  ended.stopWaiting?.();
  ended.stopWaiting = null;
  ended.stopWatchingVisibility?.();
  ended.stopWatchingVisibility = null;
  if (intent === ended) intent = null;
}

/** The intent to open a session (press or focus on its row or tab): its lane
 *  read, then the content its first paint needs. The read is acknowledged a
 *  moment before the lane reaches the store, so the content waits for the lane
 *  itself: one wait per session, ended by the lane's delivery (even an empty
 *  one), the read failing, or the intent being finalized unopened. */
export function prepareSessionOpen(sessionId: string): Promise<boolean> {
  if (intent?.sessionId === sessionId && !intent.ended) {
    const active = intent;
    if (active.attachWait && !active.stopWaiting && defaultSessionLaneStore.get(sessionId)) {
      endIntent(active);
      prepareSessionRows(sessionId);
    }
    return active.read;
  }
  if (intent) endIntent(intent);
  warmMarkdownWorker();
  const visibleActivation = usesVisibleSessionActivation();
  // On core-direct visible activation, skip non-positioned preview reads that positioned
  // thread/resume immediately discards, and only subscribe for uncached lane delivery once
  // navigation confirms so speculative hovers never leave dangling store listeners.
  const read = visibleActivation ? Promise.resolve(true) : requestSessionRead(sessionId);
  const current: OpenIntent = {
    token: ++lastToken,
    sessionId,
    read,
    ended: false,
    confirmed: false,
    stopWaiting: null,
    attachWait: null,
    stopWatchingVisibility: null,
  };
  intent = current;
  const deliver = () => {
    if (defaultSessionLaneStore.sessionEnded(sessionId)) {
      endIntent(current);
      return true;
    }
    if (!defaultSessionLaneStore.get(sessionId)) return false;
    endIntent(current);
    prepareSessionRows(sessionId);
    return true;
  };
  const attachWait = () => {
    if (current.ended || current.stopWaiting) return;
    if (!deliver()) current.stopWaiting = defaultSessionLaneStore.subscribe(sessionId, deliver);
  };
  if (visibleActivation) {
    if (!deliver()) current.attachWait = attachWait;
    return read;
  }
  void read.then(
    (ready) => {
      if (current.ended) return;
      if (!ready) return endIntent(current);
      attachWait();
    },
    () => endIntent(current)
  );
  return read;
}

/** The token of the live intent for a session, 0 when there is none. */
export function currentOpenToken(sessionId: string): number {
  return intent?.sessionId === sessionId && !intent.ended ? intent.token : 0;
}

export type SessionContextWarmup = (sessionId: string, leafId?: string) => (() => void) | undefined;

/** Shell-provided warmer for a session's Context breakdown on press or focus. */
export const SessionContextWarmupContext = createContext<SessionContextWarmup | null>(null);

const NON_OPEN_CONTROL_SELECTOR =
  '.workspace-tab-close, .workspace-tab-title-input, .session-row-actions, .session-row-fork-toggle, .session-title-input';

function isNonOpenControlTarget(target: EventTarget | null | undefined): boolean {
  const element = target && typeof target === 'object' && 'closest' in target ? (target as Element) : null;
  return Boolean(element?.closest?.(NON_OPEN_CONTROL_SELECTOR));
}

let confirmSeq = 0;
const confirmedAt = new Map<string, number>();

function recordSessionConfirm(sessionId: string): void {
  if (!sessionId) return;
  confirmedAt.delete(sessionId);
  confirmedAt.set(sessionId, ++confirmSeq);
  if (confirmedAt.size > 128) {
    const oldest = confirmedAt.keys().next().value;
    if (oldest !== undefined) confirmedAt.delete(oldest);
  }
}

/** The navigation to a session went ahead, synchronously in its handler: the
 *  intent that led to it keeps its wait until the lane is delivered or the
 *  session leaves the visible set. */
export function confirmSessionOpen(sessionId: string): void {
  recordSessionConfirm(sessionId);
  const active = intent;
  if (!active || active.sessionId !== sessionId || active.ended) return;
  active.confirmed = true;
  active.attachWait?.();
  if (!active.ended && !active.stopWatchingVisibility) {
    active.stopWatchingVisibility = subscribeVisibleSessionIds((visible) => {
      if (!visible.has(sessionId)) endIntent(active);
    });
  }
}

/** The handler that may have navigated is done: an intent it did not confirm
 *  was no open, so its wait ends. A token that is no longer current (a newer
 *  intent replaced it) does nothing. */
export function finalizeSessionOpen(token: number): void {
  if (token && intent?.token === token && !intent.confirmed) endIntent(intent);
}

/** Pointer and focus handlers that carry a session row's or tab's open
 *  intent, and `finalize` for the row's or tab's navigation handler (in a
 *  `finally`) and for its controls that do not navigate. A primary press or a
 *  focus starts the intent; a cancelled press, a pointer leaving while
 *  pressed, focus leaving the element, a context menu, a drag ending and the
 *  element going away finalize it. */
export function useSessionOpenIntent(
  sessionId: string,
  start: (sessionId: string) => unknown,
  options?: { leafId?: string; warmContext?: boolean }
) {
  const warmContext = useContext(SessionContextWarmupContext);
  const token = useRef(0);
  const pressed = useRef(false);
  const startRef = useRef(start);
  startRef.current = start;
  const warmRef = useRef(warmContext);
  warmRef.current = warmContext;
  const leafIdRef = useRef(options?.leafId);
  leafIdRef.current = options?.leafId;
  const warmEnabledRef = useRef(options?.warmContext !== false);
  warmEnabledRef.current = options?.warmContext !== false;
  const cancelContext = useRef<(() => void) | null>(null);
  const contextArmed = useRef(false);
  const contextConfirmMark = useRef(0);
  useEffect(() => {
    return () => {
      pressed.current = false;
      finalizeSessionOpen(token.current);
      if (contextArmed.current && (confirmedAt.get(sessionId) ?? 0) <= contextConfirmMark.current) {
        cancelContext.current?.();
      }
      cancelContext.current = null;
      contextArmed.current = false;
    };
  }, [sessionId]);
  return useMemo(() => {
    const begin = (allowContextWarm: boolean) => {
      if (!sessionId) return;
      startRef.current(sessionId);
      token.current = currentOpenToken(sessionId);
      if (allowContextWarm && !contextArmed.current && warmEnabledRef.current && warmRef.current) {
        contextArmed.current = true;
        contextConfirmMark.current = confirmedAt.get(sessionId) ?? 0;
        const cancel = warmRef.current(sessionId, leafIdRef.current);
        cancelContext.current = typeof cancel === 'function' ? cancel : null;
      }
    };
    const finalize = () => {
      pressed.current = false;
      finalizeSessionOpen(token.current);
      if (contextArmed.current) {
        const confirmed = (confirmedAt.get(sessionId) ?? 0) > contextConfirmMark.current;
        const cancel = cancelContext.current;
        cancelContext.current = null;
        contextArmed.current = false;
        if (!confirmed) cancel?.();
      }
    };
    return {
      finalize,
      handlers: {
        onPointerDownCapture: (event: { button: number; target?: EventTarget | null }) => {
          if (event.button !== 0) return;
          pressed.current = true;
          begin(!isNonOpenControlTarget(event.target));
        },
        onFocusCapture: (event?: { target?: EventTarget | null }) => {
          begin(!isNonOpenControlTarget(event?.target));
        },
        onBlur: (event: { currentTarget: Element; relatedTarget: EventTarget | null }) => {
          // Pressing the row moves focus within it, and away from where it was.
          if (pressed.current || event.currentTarget.contains(event.relatedTarget as Node | null)) return;
          finalize();
        },
        onPointerUpCapture: () => {
          pressed.current = false;
        },
        onDragEnd: finalize,
        onPointerCancel: finalize,
        onPointerLeave: () => {
          if (pressed.current) finalize();
        },
      },
    };
  }, [sessionId]);
}

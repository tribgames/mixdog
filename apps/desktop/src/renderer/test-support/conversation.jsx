// A conversation as the app draws it, over the records it is given: for the tests of its list, and for the pictures of
// scripts/probes/part-shot.mjs.
import { useCallback, useLayoutEffect, useRef, useSyncExternalStore } from 'react';
import { flushSync } from 'react-dom';
import { PaneKeyContext } from '../pane-key-context';
import { getReplyStyle } from '../reply-style-store';
import { SteerContext } from '../steer-actions';
import { SurfaceActiveContext } from '../surface-activity';
import { TranscriptList } from '../TranscriptList';
import { TurnChangesContext } from '../TurnChangesCard';
import { useConversationLinkSurfaces } from '../use-conversation-link-surfaces';
import { useConversationRowRenderer } from '../use-conversation-row-renderer';
import { useTranscriptRows } from '../use-conversation-rows';
import { useTranscriptFollow } from '../use-transcript-follow';
import { useTranscriptReveal } from '../use-transcript-reveal';

window.mixdogDesktop = {
  invokeCapability: async () => ({ value: null }),
  perfLog() {},
  readReplyStyle: async () => getReplyStyle(),
  writeReplyStyle: async (style) => style,
};
const steer = { actions: { sendNow() {}, cancel() {}, retry() {} }, draft: { current: null }, canSendNow: true };
const noop = () => {};
export const session = 'work';
/** What stands: its rows, its follow, and `onReveal`, called as the cover of a visit goes. */
export const pane = {};

// nudges: by row key, a box put at the end of what the row draws. provisional: the rows are a stored preview.
// bandRest: the rows reach the conversation's live end. spinner: what the core says of the running turn.
let state = {
  items: [],
  busy: true,
  liveItem: null,
  liveThought: null,
  nudges: {},
  active: true,
  visit: 0,
  dock: 0,
  provisional: false,
  bandRest: false,
  spinner: null,
};
const listeners = new Set();
const subscribe = (listener) => {
  listeners.add(listener);
  return () => listeners.delete(listener);
};
export const conversationState = () => state;
export function setConversation(next) {
  state = { ...state, ...next };
  flushSync(() => {
    for (const listener of listeners) listener();
  });
}

function Shell() {
  const { items, busy, liveItem, liveThought, nudges, active, visit, dock, provisional, bandRest, spinner } =
    useSyncExternalStore(subscribe, conversationState);
  const viewport = useRef(null);
  const content = useRef(null);
  const scrollToEndRef = useRef(noop);
  const setAnchorBottomRef = useRef(noop);
  const follow = useTranscriptFollow({ viewport, content, sessionKey: session, scrollToEndRef, setAnchorBottomRef });
  pane.follow = follow;
  const { transcriptRows, settledTurnKeys } = useTranscriptRows({
    identity: session,
    sessionKey: session,
    settledItems: items,
    settledRowItems: items,
    failedTurnKeys: [],
    precomputedTurnKeys: null,
    pendingItems: [],
    steerItems: [],
    liveItem,
    liveThought,
    busy,
    commandBusy: false,
    commandActivityVisible: false,
    commandActivityStartedAt: 0,
    optimisticActivityStartedAt: 0,
    following: follow.following,
    bandRest,
  });
  pane.rows = transcriptRows;
  const links = useConversationLinkSurfaces(
    {},
    { turnChangesSessionId: session, turnChangesBusy: busy, turnChangesRunning: false, runningTurnKey: '' }
  );
  const { renderTranscriptRow } = useConversationRowRenderer({
    snapshot: { sessionId: session, busy, spinner: busy ? spinner : null },
    disclosureScope: session,
    readOnly: false,
    transitioning: false,
    onOpenSettings: noop,
    settledItems: items,
    settledTurnKeys,
    optimisticActivityStartedAt: 0,
    submit: async () => true,
    questionCard: null,
    agentMode: false,
  });
  const renderRow = useCallback(
    (row, index, rows) => {
      const node = renderTranscriptRow(row, index, rows);
      const nudge = nudges[row.key];
      if (!nudge) return node;
      const height = `calc(${nudge.px}px + var(--late-${nudge.name}, 0px))`;
      return (
        <>
          {node}
          <i className="nudge" style={{ display: 'block', height }}>
            {nudge.pending && <span hidden data-transcript-pending="" />}
          </i>
        </>
      );
    },
    [nudges, renderTranscriptRow]
  );
  const revealed = useTranscriptReveal({
    identity: session,
    visit,
    enabled: active,
    draft: false,
    viewport,
    content,
    hasScrollGesture: follow.hasScrollGesture,
    pinned: follow.following,
    provisional,
  });
  // biome-ignore lint/correctness/useExhaustiveDependencies: every visit tells anew
  useLayoutEffect(() => {
    if (revealed) pane.onReveal?.();
  }, [revealed, visit]);
  return (
    <SurfaceActiveContext.Provider value={active}>
      <SteerContext.Provider value={steer}>
        <TurnChangesContext.Provider value={links.turnChangesSurface}>
          <section className="conversation" style={{ height: '100vh' }}>
            <div className="transcript-shell">
              <div
                className="transcript"
                ref={viewport}
                role="log"
                // biome-ignore lint/a11y/noNoninteractiveTabindex: as the app's own pane
                tabIndex={0}
                onScroll={follow.handleScroll}
                onWheel={follow.handleWheel}
                onPointerDown={follow.handlePointerDown}
                onPointerUp={follow.handlePointerUp}
                onTouchStart={follow.handleTouchStart}
                onTouchMove={follow.handleTouchMove}
                onTouchEnd={follow.handleTouchEnd}
                onTouchCancel={follow.handleTouchEnd}
                style={revealed ? undefined : { visibility: 'hidden' }}
              >
                <div className="thread">
                  <TranscriptList
                    sessionKey={session}
                    rows={transcriptRows}
                    viewport={viewport}
                    content={content}
                    shouldAnchorBottom={follow.following}
                    scrollToEndRef={scrollToEndRef}
                    setAnchorBottomRef={setAnchorBottomRef}
                    markProgrammaticScroll={follow.markProgrammaticScroll}
                    hasScrollGesture={follow.hasScrollGesture}
                    hasTouchScroll={follow.holdsScrollCorrections}
                    touchHoldsCorrections={follow.touchHoldsCorrections}
                    onSelectionAutoScroll={follow.handleSelectionAutoScroll}
                    onSelectionHold={follow.handleSelectionHold}
                    onFollowYield={follow.pause}
                    renderRow={renderRow}
                  />
                </div>
              </div>
            </div>
            {dock > 0 && <div className="composer-region" style={{ height: dock }} />}
          </section>
        </TurnChangesContext.Provider>
      </SteerContext.Provider>
    </SurfaceActiveContext.Provider>
  );
}

/** The conversation of the records last given to `setConversation`. */
export function Conversation() {
  return (
    <PaneKeyContext.Provider value="pane">
      <Shell />
    </PaneKeyContext.Provider>
  );
}

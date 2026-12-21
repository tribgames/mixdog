import { type ReactNode, useCallback, useMemo, useRef } from 'react';
import { undoCutOf, useMessageUndo } from './message-undo';
import { roomIdOfSession } from '../shared/core-src/runtime/agent/orchestrator/session/agent-room.mjs';
import { useAgentRoom } from './agent-room-store';
import { MarkdownMentionNamesContext } from './markdown-mentions';
import { collapseSelectionOnPress, JumpToLatestButton } from './conversation-support';
import { t } from './i18n';
import { ImageCheckStatus } from './ImageRefusalActions';
import { MessageUndoMarker } from './MessageUndoBand';
import {
  MarkdownOpenFileContext,
  MarkdownOpenFolderContext,
  MarkdownProjectContext,
  MarkdownSessionContext,
} from './MarkdownLink';
import { PromptNav } from './prompt-nav';
import { ReplySelectionMenu } from './ReplySelectionMenu';
import { TranscriptDevicesContext, TranscriptViewerDeviceContext } from './transcript-row';
import type { TranscriptRowModel } from './transcript-rows';
import { useScrollProgress } from './scroll-progress';
import { TranscriptList } from './TranscriptList';
import { createDrawnTurnChanges } from './turn-changes-model';
import {
  TurnCardsDrawnContext,
  TurnCardsWithheldContext,
  TurnChangesContext,
  TurnRowsContext,
  type TurnChangesSurface,
} from './TurnChangesCard';
import { TrailingTurnKeyContext, trailingOpenTurnKey } from './transcript-visualize-card';
import type { ConversationTimeline } from './use-conversation-timeline';
import type { ConversationTranscriptSource } from './use-conversation-transcript-source';
import type { ConversationViewport } from './use-conversation-viewport';
import { transcriptHistoryLead } from './use-transcript-history';
import { Button } from './ui/primitives';
import { BrandTile } from './WorkspaceEmptyState';

type OpenFile = (project: string, rel: string, line?: number, accessToken?: string, column?: number) => void;
type OpenFolder = (project: string, rel: string) => void;

/** An empty draft carries only the centered brand watermark; sessions and
 *  transitions never show it. */
function conversationShowsWelcome({
  draftMode,
  routeSessionId,
  activeProjectPath,
  itemCount,
  pendingPromptCount,
  streaming,
  transitioning,
  visibleWarmPaintHandoff,
}: {
  draftMode: boolean;
  routeSessionId: string;
  activeProjectPath: string;
  itemCount: number;
  pendingPromptCount: number;
  streaming: boolean;
  transitioning: boolean;
  visibleWarmPaintHandoff: boolean;
}): boolean {
  if (visibleWarmPaintHandoff) return true;
  return (
    (draftMode || (!routeSessionId && Boolean(activeProjectPath))) &&
    itemCount === 0 &&
    pendingPromptCount === 0 &&
    !streaming &&
    !transitioning
  );
}

function welcomeWatermark(visibleWarmPaintHandoff: boolean) {
  return (
    <div
      className={`thread-welcome thread-welcome-task${visibleWarmPaintHandoff ? ' thread-welcome-paint-handoff' : ''}`}
      aria-hidden="true"
    >
      <span className="welcome-logo">
        <BrandTile crop />
      </span>
    </div>
  );
}

/** The contexts every transcript row and file link reads. */
function TranscriptRowContexts({
  project,
  sessionId,
  openFile,
  openFolder,
  multiDevice,
  viewerDevice,
  turnChangesSurface,
  rows,
  children,
}: {
  project: string;
  sessionId: string;
  openFile?: OpenFile;
  openFolder?: OpenFolder;
  multiDevice: boolean;
  viewerDevice: string | null;
  turnChangesSurface: TurnChangesSurface | null;
  /** The transcript's rows: a turn's changes card reads its turn's own records from them. */
  rows: readonly TranscriptRowModel[];
  children: ReactNode;
}) {
  const shownRows = useRef(rows);
  shownRows.current = rows;
  const rowsOf = useCallback(() => shownRows.current, []);
  const trailingTurnKey = useMemo(() => trailingOpenTurnKey(rows), [rows]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: one set per session shown
  const withheldCards = useMemo(() => new Set<string>(), [sessionId]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: one record per session shown
  const drawnCards = useMemo(createDrawnTurnChanges, [sessionId]);
  const room = useAgentRoom(sessionId);
  const inRoom = room !== null;
  const memberNames = room?.memberNames;
  const mentionNames = useMemo(() => (inRoom ? Object.values(memberNames ?? {}) : null), [inRoom, memberNames]);
  return (
    <MarkdownProjectContext.Provider value={project}>
      <MarkdownSessionContext.Provider value={sessionId}>
        <MarkdownMentionNamesContext.Provider value={mentionNames}>
          <MarkdownOpenFileContext.Provider value={openFile ?? null}>
            <MarkdownOpenFolderContext.Provider value={openFolder ?? null}>
              <TranscriptDevicesContext.Provider value={multiDevice}>
                <TranscriptViewerDeviceContext.Provider value={viewerDevice}>
                  <TurnChangesContext.Provider value={turnChangesSurface}>
                    <TurnRowsContext.Provider value={rowsOf}>
                      <TrailingTurnKeyContext.Provider value={trailingTurnKey}>
                        <TurnCardsWithheldContext.Provider value={withheldCards}>
                          <TurnCardsDrawnContext.Provider value={drawnCards}>{children}</TurnCardsDrawnContext.Provider>
                        </TurnCardsWithheldContext.Provider>
                      </TrailingTurnKeyContext.Provider>
                    </TurnRowsContext.Provider>
                  </TurnChangesContext.Provider>
                </TranscriptViewerDeviceContext.Provider>
              </TranscriptDevicesContext.Provider>
            </MarkdownOpenFolderContext.Provider>
          </MarkdownOpenFileContext.Provider>
        </MarkdownMentionNamesContext.Provider>
      </MarkdownSessionContext.Provider>
    </MarkdownProjectContext.Provider>
  );
}

type RenderRow = (row: TranscriptRowModel, index: number, rows: readonly TranscriptRowModel[]) => ReactNode;

function rowHoldsItem(row: TranscriptRowModel, itemId: string): boolean {
  if (row._tag === 'ToolActivity') return row.items.some((item) => item.id === itemId);
  if (row._tag === 'AssistantPart') return row.item.id === itemId || row.completion?.id === itemId;
  if (row._tag === 'UserMessage' || row._tag === 'Error') return row.item?.id === itemId;
  return false;
}

/** Where a committed undo's line stands: after the row that holds the item the conversation now ends at (the receipt's
 *  `cutPosition`), else, with the rows held reaching the end, after the last one (a cut back to nothing, or an item
 *  no row paints). */
function useUndoCutRows(
  rows: readonly TranscriptRowModel[],
  renderRow: RenderRow,
  historyActive: boolean
): { renderRow: RenderRow; atEnd: boolean } {
  const cut = undoCutOf(useMessageUndo()?.pending);
  const itemId = cut?.afterItemId;
  const held = itemId ? rows.some((row) => rowHoldsItem(row, itemId)) : false;
  const cutRow = useMemo<RenderRow>(() => {
    if (!itemId || !held) return renderRow;
    return (row, index, all) =>
      rowHoldsItem(row, itemId) ? (
        <>
          {renderRow(row, index, all)}
          <MessageUndoMarker />
        </>
      ) : (
        renderRow(row, index, all)
      );
  }, [renderRow, itemId, held]);
  return { renderRow: cutRow, atEnd: Boolean(cut) && !held && !historyActive };
}

/** The scrollable transcript log: welcome watermark, the virtual timeline and
 *  the jump-to-latest control. */
export function ConversationTranscript({
  view,
  source,
  timeline,
  links,
  sessionKey,
  busy,
  draftMode,
  routeSessionId,
  activeProjectPath,
  transitioning,
  pendingPromptCount,
  visibleWarmPaintHandoff,
  project,
  multiDevice,
  viewerDevice,
  renderRow,
  itemCount,
  cover,
  intro,
  agentMode = false,
}: {
  /** An agent chat: its rows learn their estimated heights apart from coding's. */
  agentMode?: boolean;
  /** Agent mode: the contact's profile a chat with no messages yet shows. */
  intro?: ReactNode;
  view: Pick<
    ConversationViewport,
    'viewport' | 'content' | 'follow' | 'setTranscriptAnchorBottomRef' | 'scrollToEndRef'
  >;
  source: Pick<
    ConversationTranscriptSource,
    | 'requestEarlierTranscript'
    | 'requestLaterTranscript'
    | 'transcriptHistoryActive'
    | 'transcriptIdentity'
    | 'activeStreamingTail'
    | 'transcriptHistoryFailed'
    | 'retryTranscriptHistory'
  >;
  timeline: Pick<
    ConversationTimeline,
    | 'transcriptRows'
    | 'transcriptRevealed'
    | 'transcriptListShown'
    | 'jumpToLatest'
    | 'shouldAnchorTranscriptBottom'
    | 'reportTranscriptReader'
  > & { olderHistoryCapped?: boolean; rowsAtFoot?: boolean };
  links: { openFile?: OpenFile; openFolder?: OpenFolder; turnChangesSurface: TurnChangesSurface | null };
  sessionKey: string;
  busy: boolean;
  draftMode: boolean;
  routeSessionId: string;
  activeProjectPath: string;
  transitioning: boolean;
  pendingPromptCount: number;
  visibleWarmPaintHandoff: boolean;
  project: string;
  multiDevice: boolean;
  viewerDevice: string | null;
  renderRow: (row: TranscriptRowModel, index: number, rows: readonly TranscriptRowModel[]) => ReactNode;
  itemCount: number;
  /** Loading cover over the viewport alone (never the composer dock). */
  cover?: ReactNode;
}) {
  const { viewport, content, follow } = view;
  useScrollProgress(viewport, ':scope > .transcript-scroll-fade');
  const { requestEarlierTranscript, requestLaterTranscript, transcriptHistoryActive } = source;
  const revealed = timeline.transcriptRevealed;
  const rowsWithCut = useUndoCutRows(timeline.transcriptRows, renderRow, transcriptHistoryActive);
  const agentSurface = roomIdOfSession(routeSessionId) ? 'room' : 'agent';
  const showWelcome = conversationShowsWelcome({
    draftMode,
    routeSessionId,
    activeProjectPath,
    itemCount,
    pendingPromptCount,
    streaming: Boolean(source.activeStreamingTail),
    transitioning,
    visibleWarmPaintHandoff,
  });
  return (
    <div className="transcript-shell">
      {/* The top scroll fade (12-transcript.css). A real hidden element, not
        the shell's ::before: its scroll-driven opacity restyles it on every
        scroll frame, and a pseudo-element's restyle made Chromium's
        accessibility tree re-serialize the whole shell — every transcript row
        — each update (~100 ms tasks on a phone while a followed reply grew). */}
      <div className="transcript-scroll-fade" aria-hidden="true" />
      <div
        className="transcript"
        ref={viewport}
        role="log"
        aria-label={t('Conversation transcript')}
        style={revealed ? undefined : { visibility: 'hidden' }}
        data-session-key={sessionKey}
        data-following={follow.following ? 'true' : 'false'}
        aria-live="polite"
        aria-relevant="additions"
        aria-atomic="false"
        aria-busy={busy}
        // biome-ignore lint/a11y/noNoninteractiveTabindex: the scrollable log must take focus for keyboard paging.
        tabIndex={0}
        onDragStartCapture={(event) => event.preventDefault()}
        onMouseDownCapture={collapseSelectionOnPress}
        onScroll={(event) => {
          follow.handleScroll();
          if (timeline.reportTranscriptReader) {
            timeline.reportTranscriptReader();
            return;
          }
          const element = event.currentTarget;
          const lead = transcriptHistoryLead(element.clientHeight);
          if (element.scrollTop <= lead) requestEarlierTranscript();
          // A history window pages newer rows back in as the reader nears its bottom.
          else if (transcriptHistoryActive && element.scrollHeight - element.clientHeight - element.scrollTop <= lead) {
            requestLaterTranscript();
          }
        }}
        onWheel={follow.handleWheel}
        onPointerDown={follow.handlePointerDown}
        onPointerUp={follow.handlePointerUp}
        onPointerCancel={follow.handlePointerUp}
        onTouchStart={follow.handleTouchStart}
        onTouchMove={follow.handleTouchMove}
        onTouchEnd={follow.handleTouchEnd}
        onTouchCancel={follow.handleTouchEnd}
        onClick={follow.handleInteraction}
        onKeyDown={follow.handleKeyDown}
      >
        <div className="thread" data-rows-at-foot={timeline.rowsAtFoot ? 'true' : undefined}>
          {showWelcome && welcomeWatermark(visibleWarmPaintHandoff)}
          {agentMode && timeline.olderHistoryCapped && (
            <p className="conversation-deleted-notice transcript-history-cap-notice" role="status">
              {t("Earlier messages are further back past this turn's activity.")}
            </p>
          )}
          {intro &&
            itemCount === 0 &&
            pendingPromptCount === 0 &&
            !source.activeStreamingTail &&
            !transitioning &&
            intro}
          {/* ONE mount per session, always with the real rows: a placeholder
            shell mounted first made the virtual core resolve its end anchor
            against an empty list and again on the 0 -> N row swap — the
            visible up/down bounce on entering a session. */}
          <TranscriptRowContexts
            project={project}
            sessionId={draftMode ? '' : routeSessionId}
            openFile={links.openFile}
            openFolder={links.openFolder}
            multiDevice={multiDevice}
            viewerDevice={viewerDevice}
            turnChangesSurface={links.turnChangesSurface}
            rows={timeline.transcriptRows}
          >
            {timeline.transcriptListShown && (
              <TranscriptList
                key={source.transcriptIdentity.current}
                sessionKey={sessionKey}
                rows={timeline.transcriptRows}
                viewport={viewport}
                content={content}
                shouldAnchorBottom={timeline.shouldAnchorTranscriptBottom}
                markProgrammaticScroll={follow.markProgrammaticScroll}
                hasScrollGesture={follow.hasScrollGesture}
                hasTouchScroll={follow.holdsScrollCorrections}
                touchHoldsCorrections={follow.touchHoldsCorrections}
                onSelectionAutoScroll={follow.handleSelectionAutoScroll}
                onSelectionHold={follow.handleSelectionHold}
                onFollowYield={follow.pause}
                onFollowReturn={follow.resume}
                setAnchorBottomRef={view.setTranscriptAnchorBottomRef}
                scrollToEndRef={view.scrollToEndRef}
                renderRow={rowsWithCut.renderRow}
                surface={agentMode ? agentSurface : 'coding'}
                history={source.transcriptHistoryActive}
              />
            )}
          </TranscriptRowContexts>
          {!draftMode && routeSessionId && <ImageCheckStatus key={routeSessionId} sessionId={routeSessionId} />}
          {!draftMode && routeSessionId && rowsWithCut.atEnd && <MessageUndoMarker />}
        </div>
      </div>
      {!draftMode && routeSessionId && (
        <ReplySelectionMenu key={routeSessionId} viewport={viewport} sessionId={routeSessionId} sideChat={!agentMode} />
      )}
      {revealed && (
        <PromptNav
          rows={timeline.transcriptRows}
          viewport={viewport}
          sessionKey={sessionKey}
          sessionId={draftMode ? '' : routeSessionId}
          liveEnd={!transcriptHistoryActive}
          pauseFollow={follow.pause}
          toEnd={timeline.jumpToLatest}
        />
      )}
      {itemCount > 0 && <JumpToLatestButton visible={follow.showJump} onJump={timeline.jumpToLatest} />}
      {/* Over the rows, never above them in flow: the rows in hand stay where they are. */}
      {source.transcriptHistoryFailed && (
        <div className="mx-toast transcript-history-failed" role="alert" data-tone="error">
          <span className="mx-toast-copy">{t('Part of this conversation could not be loaded.')}</span>
          <Button className="mx-toast-action" onClick={source.retryTranscriptHistory}>
            {t('Retry')}
          </Button>
        </div>
      )}
      {cover}
    </div>
  );
}

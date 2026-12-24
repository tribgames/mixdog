import { memo, type ReactNode, useEffect, useState } from 'react';
import { t } from './i18n';
import { IslandSegmentPending, IslandTab, useComposerIslandTab } from './composer-island-state';
import { ErrorNotice } from './ErrorNotice';
import { readDiffStyle, TURN_REVIEW_DIFF_STYLE_KEY, type TranscriptItem, writeDiffStyle } from './desktop-types';
import { useTurnReviewDisclosure } from './use-turn-review-disclosure';
import { useTurnReviewReads } from './use-turn-review-reads';
import { useShownTurnReview, useTurnReviewSummaries } from './use-turn-review-summaries';
import { turnReviewFileItems, turnReviewHead, turnReviewSegment } from './turn-review-parts';

/** The segment's Changes source as another host lays it out (the session
 *  panel's Changes category): the same files, counts and source. */
export type TurnReviewSegmentView = Omit<
  Parameters<typeof turnReviewSegment>[0],
  'onOpenChanges' | 'onOpenChangeFile' | 'setExpanded'
>;

export const TurnReviewBar = memo(function TurnReviewBar({
  items,
  cwd,
  sessionId,
  active = true,
  busy = false,
  onOpenFile,
  variant = 'bar',
  onOpenChanges,
  onOpenChangeFile,
  renderSegment,
}: {
  /** With `segment`: draws the segment's view instead of the island's own. */
  renderSegment?: (view: TurnReviewSegmentView) => ReactNode;
  items: TranscriptItem[];
  cwd?: string;
  sessionId?: string;
  active?: boolean;
  busy?: boolean;
  onOpenFile?: (project: string, rel: string) => void;
  /** `segment`: the composer island's "Files N +a −b" entry, which opens the
   *  pane's session diff (onOpenChanges). Without onOpenChanges (no side
   *  dock) it is an island tab that expands into this file list. */
  variant?: 'bar' | 'segment';
  onOpenChanges?: () => void;
  /** The segment's file list: opens the session diff on one file. */
  onOpenChangeFile?: (path: string) => void;
}) {
  const islandTab = variant === 'segment' && !onOpenChanges;
  const disclosure = useTurnReviewDisclosure(islandTab);
  const {
    expanded,
    setExpanded,
    openFile,
    setOpenFile,
    confirmFile,
    setConfirmFile,
    reverted,
    setReverted,
    revertError,
    setRevertError,
    revertedBoundary,
    setRevertedBoundary,
    barElement,
  } = disclosure;
  const { reviewScope, reviewState, entryPending, turnBoundaryKey, refreshAgentReviews } = useTurnReviewReads({
    items,
    sessionId,
    active,
    busy,
    disclosure,
  });
  const authoritativeCheckpointId = reviewState.checkpointId;
  // The bar's own persisted Unified/Split choice, separate from the Source
  // Control and Session Diff tabs.
  const [diffStyle, setDiffStyle] = useState<'unified' | 'split'>(() => readDiffStyle(TURN_REVIEW_DIFF_STYLE_KEY));
  useEffect(() => {
    writeDiffStyle(TURN_REVIEW_DIFF_STYLE_KEY, diffStyle);
  }, [diffStyle]);
  const turn = useTurnReviewSummaries({ items, reviewScope, reviewState, revertedBoundary, turnBoundaryKey });
  const { authoritativeWorktreeSnapshot, transcriptSummary, agentSources, agentSummary } = turn;
  const sessionScoped = variant === 'segment';
  const { shownSummary, headlineStats, sources, segmentLabel, sourcePicker, emptyText, ready, unlistedCount } =
    useShownTurnReview({
      sessionScoped,
      sessionId,
      active,
      cwd,
      turn,
    });
  // An open files menu stays while its source has no files, so the source
  // picker in it can switch back.
  const [filesMenuOpen] = useComposerIslandTab('files-menu');
  // The island shows (and counts) its Changes source; it hides at zero files.
  const reviewVisible =
    !entryPending && (shownSummary.files.size > 0 || (variant === 'segment' && !expanded && filesMenuOpen));
  // An island tab whose files went away closes with them.
  const closeEmptyTab = islandTab && expanded && !reviewVisible;
  // biome-ignore lint/correctness/useExhaustiveDependencies: closeEmptyTab is the trigger; setExpanded is rebuilt each render
  useEffect(() => {
    if (closeEmptyTab) setExpanded(false);
  }, [closeEmptyTab]);
  const requestedCheckpointId = reviewScope.key === 'none' ? authoritativeCheckpointId : reviewScope.key;
  const checkpointMatches = !authoritativeCheckpointId || authoritativeCheckpointId === requestedCheckpointId;
  // Revert availability is decided by the runtime at click time. A transient
  // or stale capability read must not permanently disable an otherwise valid
  // checkpoint, but a known ID mismatch is never allowed to hit another turn.
  const canRevertTurn = Boolean(cwd && sessionId && requestedCheckpointId && checkpointMatches);
  const segmentView = (): TurnReviewSegmentView => ({
    label: segmentLabel,
    fileCount: shownSummary.files.size + unlistedCount,
    files: shownSummary.files,
    headlineStats,
    sessionId,
    historyTurns: reviewState.historyTurns,
    busy,
    sourcePicker,
    emptyText,
    ready,
  });
  // Another host decides on an empty source itself (its picker stays reachable); keep cached data visible while revalidating.
  if (renderSegment && variant === 'segment') return !ready ? null : renderSegment(segmentView());
  if (!reviewVisible) {
    // The island's count waits on a read of the core (the entry's first, or the session's changes): until it
    // answers the segment keeps its room. No view waits for it: a read can stay unanswered. The session's changes
    // answered with no file decide the segment absent, whatever the entry's read.
    const undecided = sessionScoped ? !ready || shownSummary.files.size > 0 : entryPending;
    return undecided ? <IslandSegmentPending kind="files" /> : null;
  }
  if (variant === 'segment' && !expanded) {
    return turnReviewSegment({ ...segmentView(), onOpenChanges, onOpenChangeFile, setExpanded });
  }
  const bar = (
    <section
      ref={barElement}
      className="turn-review-bar"
      aria-label={sessionScoped ? segmentLabel : t('Files changed this turn')}
      data-expanded={expanded ? 'true' : 'false'}
    >
      {turnReviewHead({
        expanded,
        setExpanded,
        setOpenFile,
        setConfirmFile,
        setRevertError,
        summary: shownSummary,
        headlineStats,
        transcriptSummary,
        agentSummary,
        agentSources: sessionScoped ? [] : agentSources,
        authoritativeWorktreeSnapshot,
        diffStyle,
        setDiffStyle,
      })}
      {/* A refusal stays OUTSIDE the disclosure so its reason is readable
          without expanding the bar. */}
      {revertError && <ErrorNotice error={revertError} />}
      <div className="turn-review-collapse" inert={!expanded} aria-hidden={!expanded}>
        <div className="turn-review-collapse-inner">
          <ul className="turn-review-files">
            {turnReviewFileItems({
              sources,
              cwd,
              reverted,
              confirmFile,
              canRevertTurn,
              busy,
              openFile,
              setOpenFile,
              onOpenFile,
              diffStyle,
              sessionId,
              requestedCheckpointId,
              turnBoundaryKey,
              setConfirmFile,
              setRevertError,
              setReverted,
              setRevertedBoundary,
              refreshAgentReviews,
            })}
          </ul>
        </div>
      </div>
    </section>
  );
  return islandTab ? <IslandTab>{bar}</IslandTab> : bar;
});

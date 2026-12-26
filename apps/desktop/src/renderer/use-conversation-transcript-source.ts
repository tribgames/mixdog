import type { ConversationView } from './desktop-snapshot-store';
import { EMPTY_TRANSCRIPT_ITEMS, type TranscriptItem } from './desktop-types';
import { useStreamingTail } from './use-conversation-rows';
import { useConversationTranscriptIdentity } from './use-conversation-transcript-identity';
import { positionedFactsOf, transcriptHistoryOf, useTranscriptWindow } from './use-transcript-history';

export type ConversationTranscriptSource = ReturnType<typeof useConversationTranscriptSource>;

/** The transcript this pane renders: settled items, the live streaming tail,
 *  older-history paging, and the timeline identity. */
export function useConversationTranscriptSource({
  snapshot,
  historySessionId,
  transcriptSessionKey,
  transcriptPending,
  timelineMounted,
  suppressDraftSubmitPaintHandoff,
  following,
  agentMode = false,
}: {
  snapshot: ConversationView;
  /** The reader follows the live tail (the history window ends there). */
  following: boolean;
  /** Empty for a draft: it has no older history to page. */
  historySessionId: string;
  transcriptSessionKey: string;
  transcriptPending: boolean;
  timelineMounted: { current: boolean };
  suppressDraftSubmitPaintHandoff: { current: boolean };
  /** An agent chat or bot room: enables visible-extent paging past hidden tool rows. */
  agentMode?: boolean;
}) {
  const liveItems = Array.isArray(snapshot.items) ? snapshot.items : EMPTY_TRANSCRIPT_ITEMS;
  // What the host states of the window: an absent `transcriptHasOlder` is "says nothing" only when no history is stated.
  const stated = transcriptHistoryOf(snapshot);
  // A stored view holds what it holds: nothing above it is read before the PC's own window takes its place.
  const stored = snapshot.transcriptStored === true;
  const history = useTranscriptWindow(
    stored ? '' : historySessionId,
    liveItems,
    stated === 'unknown' ? undefined : stated === 'older',
    following,
    typeof snapshot.transcriptWindowStart === 'string' ? snapshot.transcriptWindowStart : undefined,
    typeof snapshot.transcriptGeneration === 'number' ? snapshot.transcriptGeneration : undefined,
    historySessionId ? positionedFactsOf<TranscriptItem>(snapshot as Record<string, unknown>) : undefined,
    agentMode
  );
  // A history window shows past rows only: the live streaming line stays
  // with the live tail.
  const settledItems = history.items as TranscriptItem[];
  const { activeStreamingTail, liveItemCount, settledRowItems } = useStreamingTail(
    history.historyActive ? null : (snapshot.streamingTail as TranscriptItem | null | undefined),
    settledItems
  );
  const streamingThought = history.historyActive ? null : (snapshot.streamingThought ?? null);
  const identity = useConversationTranscriptIdentity({
    transcriptSessionKey,
    transcriptPending,
    timelineMounted,
    suppressDraftSubmitPaintHandoff,
  });
  return {
    settledItems,
    /** The live tail's rows (submission, the running turn, links), whatever
     *  window the reader scrolled into. */
    liveSettledItems: liveItems,
    activeStreamingTail,
    streamingThought,
    liveItemCount,
    settledRowItems,
    requestEarlierTranscript: history.requestEarlier,
    requestLaterTranscript: history.requestLater,
    /** A positioned transcript's paging: told the first and last items in the reader's view; null for a window paged by
     *  scroll offsets (`requestEarlierTranscript`, `requestLaterTranscript`). */
    transcriptReaderAt: history.readerAt,
    resetTranscriptToLive: history.resetToLive,
    transcriptHistoryActive: history.historyActive,
    /** Older rows exist above the ones shown (undefined: the host does not say). */
    transcriptHasOlder: history.hasOlder,
    /** Newer rows exist below the ones shown (the reader is in a past history stretch). */
    transcriptHasNewer: history.hasNewer,
    /** A draft has no older rows, including while its new session's first snapshot is on the way. */
    transcriptHistoryStart: !historySessionId || (stored ? stated === 'held' : history.atStart),
    /** A read of older rows is out: its page lands above the rows shown. */
    transcriptOlderReading: history.olderReading,
    /** The rows around a record the pane is to open at are read (a search hit outside the window). */
    transcriptAroundReading: history.aroundReading,
    /** Bot room only: older history exists above the window retention bound while no visible rows fill the pane. */
    transcriptOlderCapped: history.olderCapped,
    /** A read the visit waited on (the rows around a record opened, the page above a tail that shows nothing) failed or
     *  went unanswered: the rows in hand are shown, and `retryTranscriptHistory` asks again. */
    transcriptHistoryFailed: history.historyFailed,
    retryTranscriptHistory: history.retryHistory,
    transcriptHistoryRevision: history.revision,
    ...identity,
  };
}

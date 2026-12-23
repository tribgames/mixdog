import type { ReactNode } from 'react';
import { MarkdownParseOffscreenContext, type MarkdownParseOffscreenMode } from './markdown-parse-offscreen';
import { HeightSeat } from './transcript-height-motion';
import { transcriptRowVariant } from './transcript-list-estimates';
import { paintsNothing, type TranscriptRowNodes } from './transcript-list-row-nodes';
import { BandDividerContext, isCompactionDivider, isThreadDivider } from './transcript-primitives';
import type { TranscriptRowModel } from './transcript-rows';

/** What the stylesheet keys a row's gaps and bands off, on the row's content (`renderFlowRow`): each moves the row's
 *  height. */
export const ROW_STEP_ATTRIBUTES = [
  'data-tag',
  'data-turn-end',
  'data-band-seat',
  'data-band-lead',
  'data-step-before',
  'data-after-changes',
  'data-divider-step',
  'data-divider-gap',
  'data-blank',
  'data-band-idle',
] as const;

/** How a row sits against its neighbours: whether it paints, and the gaps and
 *  bands the stylesheet keys off (12-transcript.css). */
export function rowSteps(
  row: TranscriptRowModel,
  index: number,
  rows: readonly TranscriptRowModel[],
  node: ReactNode,
  rowNodes: TranscriptRowNodes
) {
  const blank = paintsNothing(node);
  const above = rowNodes.paintedAbove(index);
  // Rows below that paint nothing (a reaction-only turn's tool round) do not
  // keep the turn open: the turn ends at the next painted row.
  const nextIndex = rowNodes.paintedBelow(index);
  const next = rows[nextIndex];
  const before = rows[above];
  const previous = blank ? undefined : before?._tag;
  // The live band under a reply part or tool card is the same 40px status
  // slot as the completion footer that replaces it (12-transcript.css): the
  // row above it takes no step, the band leads in itself.
  const leadsBand = (tag: TranscriptRowModel['_tag'] | undefined) => tag === 'AssistantPart' || tag === 'ToolActivity';
  const part = (tag: TranscriptRowModel['_tag'] | undefined) =>
    tag === 'AssistantPart' || tag === 'ToolActivity' || tag === 'Error';
  // A turn's end standing on its own (no reply to close) or the error that ended it takes the band's place: it has the
  // band's height wherever the band stood (data-band-seat) and leads in as the band did, so the band going for it moves
  // nothing.
  const endsTurn = (row._tag === 'AssistantPart' && row.item.kind === 'turndone') || row._tag === 'Error';
  // A divider takes the band's place the same way, whether the band then goes on under it or not.
  const divides = row._tag === 'AssistantPart' && isThreadDivider(row.item);
  const dividedAbove = !blank && before?._tag === 'AssistantPart' && isThreadDivider(before.item);
  const seated = endsTurn || divides;
  // A divider stands apart from the rows around it (12-transcript.css). Above, it stands as the band stood (its
  // lead, a prompt's own room or a turn gap), so the band's compacting state ending for it moves nothing. Below,
  // the row carries a full step, or the turn gap grows to it; the band alone leads in under a divider as it does
  // under any part.
  const dividerStep =
    !blank &&
    row._tag !== 'TurnGap' &&
    ((dividedAbove && row._tag !== 'Thinking') ||
      (divides &&
        before !== undefined &&
        before._tag !== 'UserMessage' &&
        before._tag !== 'TurnGap' &&
        !leadsBand(previous)));
  const dividerGap = row._tag === 'TurnGap' && dividedAbove;
  const bandLead = !dividerStep && (row._tag === 'Thinking' || seated) && leadsBand(previous);
  const dividerAbove =
    row._tag === 'Thinking' && before?._tag === 'AssistantPart' && isCompactionDivider(before.item)
      ? String(before.item.id ?? before.key)
      : '';
  const stepBefore = !dividerStep && !bandLead && row._tag !== 'TurnGap' && part(previous);
  // A message sent while the turn runs stands under the turn's rows so far, and the turn's answer lands above it: the
  // row it stands under has not ended its turn.
  const opened = next?._tag === 'TurnGap' ? rows[rowNodes.paintedBelow(nextIndex)] : undefined;
  const sentMeanwhile = opened?._tag === 'UserMessage' && Boolean(opened.item.steer);
  const turnEnd =
    !blank &&
    !part(row._tag) &&
    !(row._tag === 'UserMessage' && row.item.pending === true) &&
    (!next || (next._tag === 'TurnGap' && !sentMeanwhile));
  // A turn's changed-files card closes its stack: a row after it in the same
  // turn takes the turn gap, never the 8px part step (12-transcript.css).
  const afterChanges =
    stepBefore && (before?._tag === 'AssistantPart' || before?._tag === 'Error') && Boolean(before.turnChanges);
  return {
    blank,
    bandSeat: seated && !blank,
    bandLead,
    stepBefore,
    turnEnd,
    afterChanges,
    dividerAbove,
    dividerStep,
    dividerGap,
  };
}

export function renderFlowRow(
  index: number,
  rows: readonly TranscriptRowModel[],
  bindRowElement: (key: unknown) => (node: HTMLDivElement | null) => void,
  rowNodes: TranscriptRowNodes,
  offscreen: boolean,
  parseMode: MarkdownParseOffscreenMode,
  pinnedOutside: boolean,
  waiting: ReadonlySet<string>,
  initialHeight?: number,
  /** The row has left the rows: it eases shut, then this lets it go. */
  onLeft?: () => void
) {
  const row = rows[index];
  if (!row) return null;
  const node = rowNodes.nodeAt(index);
  const { blank, bandSeat, bandLead, stepBefore, turnEnd, afterChanges, dividerAbove, dividerStep, dividerGap } =
    rowSteps(row, index, rows, node, rowNodes);
  const variant = transcriptRowVariant(rows, index, waiting);
  const content = (
    <div
      className="transcript-virtual-row-content"
      data-slot="session-turn-message-container"
      data-index={index}
      data-tag={row._tag}
      data-turn-end={turnEnd ? 'true' : undefined}
      data-band-seat={bandSeat ? 'true' : undefined}
      data-band-lead={bandLead ? 'true' : undefined}
      data-step-before={stepBefore ? 'true' : undefined}
      data-after-changes={afterChanges ? 'true' : undefined}
      data-divider-step={dividerStep ? 'true' : undefined}
      data-divider-gap={dividerGap ? 'true' : undefined}
      data-blank={blank ? 'true' : undefined}
      data-band-idle={row._tag === 'Thinking' && !row.active ? 'true' : undefined}
      data-variant={variant || undefined}
    >
      <MarkdownParseOffscreenContext.Provider value={parseMode}>
        {row._tag === 'Thinking' ? (
          <BandDividerContext.Provider value={dividerAbove}>{node}</BandDividerContext.Provider>
        ) : (
          node
        )}
      </MarkdownParseOffscreenContext.Provider>
    </div>
  );
  // A prompt sent, the gap above it and the working line under it land whole in the frame the send lands.
  const leads =
    row._tag === 'UserMessage' ||
    (row._tag === 'TurnGap' && rows[index + 1]?._tag === 'UserMessage') ||
    (row._tag === 'Thinking' && rows[index - 1]?._tag === 'UserMessage');
  const room = row._tag === 'AssistantPart' ? row.item.room?.kind : '';
  const shape =
    row._tag === 'TurnGap'
      ? dividerGap
      : `${blank}:${dividerStep}:${bandLead}:${afterChanges}:${stepBefore}:${variant}:${room ?? ''}`;
  return (
    <div
      className="transcript-virtual-row"
      key={row.key}
      data-height-seat=""
      data-index={index}
      data-timeline-key={String(row.key)}
      data-offscreen={offscreen ? 'true' : undefined}
      data-pinned-outside={pinnedOutside ? 'true' : undefined}
      ref={bindRowElement(row.key)}
    >
      <HeightSeat
        motionKey={shape}
        initialHeight={initialHeight}
        leads={leads}
        collapsed={Boolean(onLeft)}
        onLanded={onLeft}
        rowContent={content}
      />
    </div>
  );
}

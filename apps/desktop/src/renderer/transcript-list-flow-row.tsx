import {
  Bot,
  CodeXml,
  FileText,
  Globe,
  Lightbulb,
  type LucideIcon,
  MessageCircle,
  Search,
  Terminal,
  Wrench,
} from 'lucide-react';
import { memo, type ReactNode } from 'react';
import { MarkdownParseOffscreenContext, type MarkdownParseOffscreenMode } from './markdown-parse-offscreen';
import { HeightSeat } from './transcript-height-motion';
import { stepsWide } from './transcript-row-estimates';
import { transcriptRowVariant } from './transcript-list-estimates';
import { drawsSame } from './transcript-list-row-equality';
import { paintsNothing, type TranscriptRowNodes } from './transcript-list-row-nodes';
import { BandDividerContext, isCompactionDivider, isThreadDivider } from './transcript-primitives';
import type { TranscriptRowModel } from './transcript-rows';
import { followsWithin, isInside, type WorkSign, workSign } from './turn-fold';

const SIGN_ICONS: Readonly<Record<WorkSign, LucideIcon>> = {
  say: MessageCircle,
  think: Lightbulb,
  reply: Bot,
  read: FileText,
  search: Search,
  edit: CodeXml,
  run: Terminal,
  web: Globe,
  use: Wrench,
};

/** What the stylesheet keys a row's gaps and bands off, on the row's content (`FlowRow`): each moves the row's
 *  height. */
export const ROW_STEP_ATTRIBUTES = [
  'data-tag',
  'data-turn-end',
  'data-band-seat',
  'data-band-lead',
  'data-step-before',
  'data-after-changes',
  'data-inside',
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
  const leadsBand = (tag: TranscriptRowModel['_tag'] | undefined) =>
    tag === 'AssistantPart' || tag === 'ToolActivity' || tag === 'TurnWork';
  const part = (tag: TranscriptRowModel['_tag'] | undefined) => leadsBand(tag) || tag === 'Error';
  // A turn's end standing on its own (no reply to close) or the error that ended it takes the band's place: it has the
  // band's height wherever the band stood (data-band-seat) and leads in as the band did, so the band going for it moves
  // nothing.
  const endsTurn = (row._tag === 'AssistantPart' && row.item.kind === 'turndone') || row._tag === 'Error';
  // A divider takes the band's place the same way, whether the band then goes on under it or not.
  const divides = row._tag === 'AssistantPart' && isThreadDivider(row.item);
  const dividedAbove = !blank && before?._tag === 'AssistantPart' && isThreadDivider(before.item);
  const seated = endsTurn || divides;
  // The line of a turn's work stands where the band stood when that work began, and a group under a divider where the
  // band went into it.
  const works = row._tag === 'TurnWork' || (row._tag === 'ToolActivity' && dividedAbove);
  // A divider stands apart from the rows around it (12-transcript.css). Above, it stands as the band stood (its
  // lead, a prompt's own room or a turn gap), so the band's compacting state ending for it moves nothing. Below,
  // the row carries a full step, or the turn gap grows to it; the band alone, and what stands in its place, leads in
  // under a divider as it does under any part.
  const dividerStep =
    !blank &&
    row._tag !== 'TurnGap' &&
    ((dividedAbove && row._tag !== 'Thinking' && !works) ||
      (divides &&
        before !== undefined &&
        before._tag !== 'UserMessage' &&
        before._tag !== 'TurnGap' &&
        !leadsBand(previous)));
  const dividerGap = row._tag === 'TurnGap' && dividedAbove;
  const bandLead = !dividerStep && (row._tag === 'Thinking' || seated || works) && leadsBand(previous);
  const dividerAbove =
    row._tag === 'Thinking' && before?._tag === 'AssistantPart' && isCompactionDivider(before.item)
      ? String(before.item.id ?? before.key)
      : '';
  const rest = row._tag === 'BandRest';
  const stepBefore = !dividerStep && !bandLead && !rest && row._tag !== 'TurnGap' && part(previous);
  // A message sent while the turn runs stands under the turn's rows so far, and the turn's answer lands above it: the
  // row it stands under has not ended its turn.
  const opened = next?._tag === 'TurnGap' ? rows[rowNodes.paintedBelow(nextIndex)] : undefined;
  const sentMeanwhile = opened?._tag === 'UserMessage' && Boolean(opened.item.steer);
  const turnEnd =
    !blank &&
    !rest &&
    !part(row._tag) &&
    !(row._tag === 'UserMessage' && row.item.pending === true) &&
    (!next || (next._tag === 'TurnGap' && !sentMeanwhile));
  // A turn's changed-files card closes its stack: a row after it in the same
  // turn takes the turn gap, never the 8px part step (12-transcript.css).
  const afterChanges = stepBefore && stepsWide(before, row);
  const within = isInside(row) && !blank;
  const heads = within && !followsWithin(row, before);
  // The stretch is this row and, under words or a thought, the calls they led to: the rail goes on when another follows.
  const goesOn =
    next !== undefined &&
    isInside(next) &&
    (!followsWithin(next, row) || isInside(rows[rowNodes.paintedBelow(nextIndex)]));
  const over = heads && before?._tag !== 'TurnWork' ? 'over' : '';
  const under = within && goesOn ? 'under' : '';
  return {
    inside: heads ? 'head' : within ? 'on' : '',
    sign: heads ? workSign(row, next) : undefined,
    rail: [over, under].filter(Boolean).join(' '),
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

type BindRow = (node: HTMLDivElement | null) => void;

type FlowRowProps = ReturnType<typeof rowSteps> & {
  rowKey: unknown;
  index: number;
  tag: TranscriptRowModel['_tag'];
  bandIdle: boolean;
  variant: string;
  /** `HeightSeat` `leads`. */
  leads: boolean | string;
  /** What of the row's standing eases as it changes (`HeightSeat` `motionKey`). */
  shape: unknown;
  offscreen: boolean;
  parseMode: MarkdownParseOffscreenMode;
  pinnedOutside: boolean;
  bind: BindRow;
  initialHeight: number | undefined;
  /** `HeightSeat` `yields`. */
  yields: boolean;
  /** The row has left the rows: it eases shut, then this lets it go. */
  onLeft: (() => void) | undefined;
  node: ReactNode;
};

/** How each input of a row is compared with the one it was drawn with. One added to `FlowRowProps` does not compile until
 *  it is named here. */
const SAME_INPUT: Readonly<Record<keyof FlowRowProps, (a: unknown, b: unknown) => boolean>> = {
  rowKey: Object.is,
  index: Object.is,
  tag: Object.is,
  blank: Object.is,
  bandSeat: Object.is,
  bandLead: Object.is,
  bandIdle: Object.is,
  stepBefore: Object.is,
  turnEnd: Object.is,
  afterChanges: Object.is,
  inside: Object.is,
  sign: Object.is,
  rail: Object.is,
  dividerAbove: Object.is,
  dividerStep: Object.is,
  dividerGap: Object.is,
  yields: Object.is,
  variant: Object.is,
  leads: Object.is,
  shape: Object.is,
  offscreen: Object.is,
  parseMode: Object.is,
  pinnedOutside: Object.is,
  bind: Object.is,
  initialHeight: Object.is,
  onLeft: Object.is,
  node: drawsSame,
};
const INPUTS = Object.keys(SAME_INPUT) as (keyof FlowRowProps)[];
const sameInputs = (a: FlowRowProps, b: FlowRowProps): boolean =>
  INPUTS.every((input) => SAME_INPUT[input](a[input], b[input]));

/** One mounted row. It draws again when its content, its place or how it stands changed, not with every list of rows. */
const FlowRow = memo(function FlowRow({
  rowKey,
  index,
  tag,
  blank,
  bandSeat,
  bandLead,
  bandIdle,
  stepBefore,
  turnEnd,
  afterChanges,
  inside,
  sign,
  rail,
  dividerAbove,
  dividerStep,
  dividerGap,
  variant,
  leads,
  shape,
  offscreen,
  parseMode,
  pinnedOutside,
  bind,
  initialHeight,
  yields,
  onLeft,
  node,
}: FlowRowProps) {
  const Sign = sign && SIGN_ICONS[sign];
  const content = (
    <div
      className="transcript-virtual-row-content"
      data-slot="session-turn-message-container"
      data-index={index}
      data-tag={tag}
      data-turn-end={turnEnd ? 'true' : undefined}
      data-band-seat={bandSeat ? 'true' : undefined}
      data-band-lead={bandLead ? 'true' : undefined}
      data-step-before={stepBefore ? 'true' : undefined}
      data-after-changes={afterChanges ? 'true' : undefined}
      data-inside={inside || undefined}
      data-sign={sign}
      data-rail={rail || undefined}
      data-divider-step={dividerStep ? 'true' : undefined}
      data-divider-gap={dividerGap ? 'true' : undefined}
      data-blank={blank ? 'true' : undefined}
      data-band-idle={bandIdle ? 'true' : undefined}
      data-variant={variant || undefined}
    >
      {Sign && (
        <span className="turn-work-sign" aria-hidden="true">
          <Sign size={16} />
        </span>
      )}
      <MarkdownParseOffscreenContext.Provider value={parseMode}>
        {tag === 'Thinking' ? (
          <BandDividerContext.Provider value={dividerAbove}>{node}</BandDividerContext.Provider>
        ) : (
          node
        )}
      </MarkdownParseOffscreenContext.Provider>
    </div>
  );
  return (
    <div
      className="transcript-virtual-row"
      data-height-seat=""
      data-index={index}
      data-timeline-key={String(rowKey)}
      data-offscreen={offscreen ? 'true' : undefined}
      data-pinned-outside={pinnedOutside ? 'true' : undefined}
      ref={bind}
    >
      <HeightSeat
        motionKey={shape}
        step={stepBefore}
        initialHeight={initialHeight}
        leads={leads}
        collapsed={Boolean(onLeft)}
        yields={yields}
        onLanded={onLeft}
        rowContent={content}
      />
    </div>
  );
}, sameInputs);

export function renderFlowRow(
  index: number,
  rows: readonly TranscriptRowModel[],
  bindRowElement: (key: unknown) => BindRow,
  rowNodes: TranscriptRowNodes,
  offscreen: boolean,
  parseMode: MarkdownParseOffscreenMode,
  pinnedOutside: boolean,
  waiting: ReadonlySet<string>,
  initialHeight?: number,
  /** The row takes the place of the band or of its rest. */
  takesBand = false,
  onLeft?: () => void
) {
  const row = rows[index];
  if (!row) return null;
  const node = rowNodes.nodeAt(index);
  const steps = rowSteps(row, index, rows, node, rowNodes);
  const { blank, bandLead, stepBefore, afterChanges, dividerStep, dividerGap } = steps;
  const place = rowNodes.among(index);
  const variant = transcriptRowVariant(place.rows, place.index, waiting);
  const line = row._tag === 'ToolActivity' && row.line === true;
  const sentUnder =
    row._tag === 'ToolActivity' && rows[index + 1]?._tag === 'TurnGap' && rows[index + 2]?._tag === 'UserMessage';
  // A prompt sent, the gap above it and the working line under it land whole in the frame the send lands; so does the
  // group that takes the working line in, where the line stood, and the line of folded work. The group a prompt comes
  // under gives up what it took for that line in the same frame: eased, the rows over it would come down after the send
  // had raised them. The line it takes in as that prompt is taken back eases with the prompt's room.
  const works = line && !sentUnder ? 'line' : sentUnder && !line ? 'sent' : '';
  const leads =
    works ||
    row._tag === 'UserMessage' ||
    (row._tag === 'TurnGap' && rows[index + 1]?._tag === 'UserMessage') ||
    ((row._tag === 'Thinking' || (row._tag === 'TurnWork' && row.line === true && index === rows.length - 1)) &&
      rows[index - 1]?._tag === 'UserMessage');
  const room = row._tag === 'AssistantPart' ? row.item.room?.kind : '';
  // A turn's gap that comes over a row stands in the place of the row's own step, whole at once: the row does not ease.
  const stepped = stepBefore || (rows[index - 1]?._tag === 'TurnGap' && row._tag !== 'Thinking');
  const shape =
    row._tag === 'TurnGap'
      ? dividerGap
      : `${blank}:${line}:${works}:${dividerStep}:${bandLead}:${afterChanges}:${stepped}:${variant}:${room ?? ''}`;
  return (
    <FlowRow
      key={row.key}
      {...steps}
      rowKey={row.key}
      index={index}
      tag={row._tag}
      // The line of a band that goes goes at once: its room alone eases shut.
      bandIdle={row._tag === 'Thinking' && (!row.active || Boolean(onLeft))}
      variant={variant}
      leads={leads}
      shape={shape}
      offscreen={offscreen}
      parseMode={parseMode}
      pinnedOutside={pinnedOutside}
      bind={bindRowElement(row.key)}
      initialHeight={initialHeight}
      yields={row._tag === 'Thinking' || row._tag === 'BandRest' || takesBand}
      onLeft={onLeft}
      node={node}
    />
  );
}

import { ChevronRight } from 'lucide-react';
import { memo, type ReactNode, useCallback, useEffect, useLayoutEffect, useMemo, useRef } from 'react';
import { thinkingLabel } from './activity-verbs';
import { FoldedFindHint, toolItemsFindText } from './conversation-find-hint';
import { formatElapsed } from './text-format';
import { type LineCounts, lineCountsOf, lineCountsWords, ToolDiffCounts } from './tool-line-counts';
import { ChangingSlot } from './transcript-changing-slot';
import { announceDisclosureToggle } from './transcript-disclosure-toggle';
import { endingThought, groupSteps, isThought, stepsAtEnd, type TurnWorkRow } from './transcript-rows';
import { chooseWork } from './chosen-work';
import { useClock } from './use-clock';
import { callsIn, toldSteps, turnWorkLabel, useModelThinks, useRunningSince, useThoughtTitle } from './working-line';

/** What stands behind the closed line alone. */
function findText(row: TurnWorkRow): string {
  return row.rows
    .map((own) => {
      if (row.shown?.includes(own.key)) return '';
      if (own._tag === 'ToolActivity') return toolItemsFindText(groupSteps(own));
      return own._tag === 'AssistantPart' ? String(own.item.text ?? '') : '';
    })
    .join('\n');
}

interface WorkWords {
  label: string;
  counts: LineCounts | null;
}

/** How long work that began at `startedAt` has gone on, from 5s; '' for none (0), so the one-second tick stops with it. */
export function useElapsed(startedAt: number): string {
  const now = useClock(startedAt > 0);
  const elapsedMs = startedAt ? now - startedAt : 0;
  return elapsedMs >= 5_000 ? formatElapsed(elapsedMs) : '';
}

export const workingTime = (elapsed: string): ReactNode =>
  elapsed && (
    <span className="tool-working">
      <span className="tool-working-elapsed">{elapsed}</span>
    </span>
  );

/** What a line or a group's header says of the work under it: what was done and the lines its edits changed, or in place of
 *  both what the model thinks of `now`. `step`: which part of the work it tells of, where that changes. `since`: when what
 *  goes on there began, where no row under it tells (0: nothing does). */
export function WorkTitle({
  label,
  counts,
  now,
  step = '',
  since,
}: WorkWords & { now: string; step?: string; since: number }) {
  const says = now || label;
  const changed = now ? null : counts;
  const elapsed = useElapsed(since);
  return (
    <span className="tool-title tool-activity-title" title={says}>
      <ChangingSlot of={now || step}>
        <b>{says}</b>
      </ChangingSlot>
      <ChangingSlot of={changed ? 'end' : ''}>
        <ToolDiffCounts counts={changed} total />
      </ChangingSlot>
      <ChangingSlot of={elapsed ? 'time' : ''}>{workingTime(elapsed)}</ChangingSlot>
    </span>
  );
}

/** The same for a screen reader, told as it changes while the turn is at work. */
export function WorkStatus({ label, counts }: WorkWords) {
  return (
    <span className="sr-only" role="status">
      {counts ? `${label} ${lineCountsWords(counts)}` : label}
    </span>
  );
}

/** The one line of a stretch of a turn's work, which opens it: the same whether the turn is at work in it or not. */
export const TurnWorkLine = memo(function TurnWorkLine({ row, sessionId }: { row: TurnWorkRow; sessionId: string }) {
  const button = useRef<HTMLButtonElement | null>(null);
  const landing = useRef<(() => void) | null>(null);
  const land = useCallback(() => {
    const landed = landing.current;
    landing.current = null;
    landed?.();
  }, []);
  // biome-ignore lint/correctness/useExhaustiveDependencies: each change of `open` is a toggle landing
  useLayoutEffect(land, [row.open, land]);
  useEffect(() => land, [land]);
  const toggle = () => {
    land();
    landing.current = announceDisclosureToggle(button.current, !row.open, true);
    // What holds the focus goes with the rows, and Safari leaves it there as a button is pressed.
    button.current?.focus({ preventScroll: true });
    chooseWork(row.rows.map(({ key }) => [key, !row.open]));
  };
  const calls = useMemo(() => callsIn(row.rows), [row.rows]);
  const steps = useMemo(() => toldSteps(row), [row]);
  const counts = useMemo(() => lineCountsOf(steps), [steps]);
  const thought = row.line && !row.over ? endingThought(stepsAtEnd(row)) : undefined;
  const title = useThoughtTitle(sessionId, thought);
  const tells = row.line === true && (!row.open || (row.thoughts === true && !row.over));
  const rests = row.over === true || (calls.length === 0 && !row.thoughts);
  const thinks = useModelThinks(sessionId, {
    tells,
    stretch: row.key,
    calls,
    thought,
    only: steps.every(isThought),
    writing: row.writing,
    rests,
  });
  const now = thinks ? title || thinkingLabel() : '';
  const label = turnWorkLabel(row, steps);
  const step = String(steps[0]?.rowId ?? steps[0]?.id ?? '');
  const runs = useRunningSince(calls);
  const since = thinks || (row.open ? 0 : runs);
  return (
    <div className="live-activity-slot" data-busy="true">
      <div className="tool-activity turn-work" data-surface="desktop" data-open={row.open ? 'true' : 'false'}>
        {row.line && <WorkStatus label={label} counts={counts} />}
        <button
          ref={button}
          type="button"
          className="tool-header tool-activity-header"
          onPointerDown={(event) => event.stopPropagation()}
          onClick={toggle}
          aria-expanded={row.open}
        >
          <WorkTitle label={label} counts={counts} now={now} step={step} since={since} />
          <FoldedFindHint folded={!row.open} text={() => findText(row)} />
          <span className="tool-chevron" aria-hidden="true">
            <ChevronRight size={16} />
          </span>
        </button>
      </div>
    </div>
  );
});

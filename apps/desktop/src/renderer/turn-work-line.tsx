import { ChevronRight } from 'lucide-react';
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef } from 'react';
import { thinkingLabel } from './activity-verbs';
import { FoldedFindHint, toolItemsFindText } from './conversation-find-hint';
import { type LineCounts, lineCountsOf, lineCountsWords, ToolDiffCounts } from './tool-line-counts';
import { ChangingSlot } from './transcript-changing-slot';
import { announceDisclosureToggle } from './transcript-disclosure-toggle';
import { endingThought, groupSteps, type TurnWorkRow } from './transcript-rows';
import { callsIn, chooseWork, turnWorkLabel, useModelThinks, useThoughtTitle } from './working-line';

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

/** What a line or a group's header says of the work under it: what was done, the lines its edits changed, then what the
 *  model thinks of `now`. */
export function WorkTitle({ label, counts, now }: WorkWords & { now: string }) {
  return (
    <span className="tool-title tool-activity-title" title={now ? `${label} · ${now}` : label}>
      <b>{label}</b>
      <ChangingSlot of={counts ? 'end' : ''}>
        <ToolDiffCounts counts={counts} total />
      </ChangingSlot>
      <ChangingSlot of={now}>{now && <span className="tool-activity-now">{now}</span>}</ChangingSlot>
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
  const counts = useMemo(() => lineCountsOf(calls), [calls]);
  const tells = row.line === true && !row.over;
  const work = tells || row.thoughts ? row.rows.findLast((own) => own._tag === 'ToolActivity') : undefined;
  const thought = work && endingThought(groupSteps(work));
  const title = useThoughtTitle(sessionId, thought);
  const rests = calls.length === 0 && !row.thoughts;
  const thinks = useModelThinks(sessionId, { tells, stretch: row.key, calls, thought, rests });
  const now = thinks ? title || thinkingLabel() : '';
  const label = (row.thoughts && (now || title)) || turnWorkLabel(row);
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
          {/* Open, the thought itself says it, in its row at the end. */}
          <WorkTitle label={label} counts={counts} now={row.thoughts || (row.open && thought) ? '' : now} />
          <FoldedFindHint folded={!row.open} text={() => findText(row)} />
          <span className="tool-chevron" aria-hidden="true">
            <ChevronRight size={16} />
          </span>
        </button>
      </div>
    </div>
  );
});

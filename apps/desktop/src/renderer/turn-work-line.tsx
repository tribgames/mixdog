import { ChevronRight } from 'lucide-react';
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef } from 'react';
import { FoldedFindHint, toolItemsFindText } from './conversation-find-hint';
import { lineCountsOf, lineCountsWords, ToolDiffCounts } from './tool-line-counts';
import { ChangingSlot } from './transcript-changing-slot';
import { announceDisclosureToggle } from './transcript-disclosure-toggle';
import { groupSteps, type TurnWorkRow } from './transcript-rows';
import { callsIn, chooseWork, turnWorkLabel } from './working-line';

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

/** The one line of a stretch of a turn's work, which opens it: the same whether the turn is at work in it or not. */
export const TurnWorkLine = memo(function TurnWorkLine({ row }: { row: TurnWorkRow }) {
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
  const label = turnWorkLabel(row);
  const changed = useMemo(() => lineCountsOf(callsIn(row.rows)), [row.rows]);
  // The lines changed are told of once words came after the calls.
  const counts = row.line && !row.over ? null : changed;
  return (
    <div className="live-activity-slot" data-busy="true">
      <div className="tool-activity turn-work" data-surface="desktop" data-open={row.open ? 'true' : 'false'}>
        {row.line && (
          <span className="sr-only" role="status">
            {counts ? `${label} ${lineCountsWords(counts)}` : label}
          </span>
        )}
        <button
          ref={button}
          type="button"
          className="tool-header tool-activity-header"
          onPointerDown={(event) => event.stopPropagation()}
          onClick={toggle}
          aria-expanded={row.open}
        >
          <span className="tool-title tool-activity-title" title={label}>
            <b>{label}</b>
            <ChangingSlot of={counts ? 'end' : ''}>
              <ToolDiffCounts counts={counts} total />
            </ChangingSlot>
          </span>
          <FoldedFindHint folded={!row.open} text={() => findText(row)} />
          <span className="tool-chevron" aria-hidden="true">
            <ChevronRight size={16} />
          </span>
        </button>
      </div>
    </div>
  );
});

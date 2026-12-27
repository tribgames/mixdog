import { ChevronRight } from 'lucide-react';
import { memo, useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef } from 'react';
import { FoldedFindHint, toolItemsFindText } from './conversation-find-hint';
import { t } from './i18n';
import { announceDisclosureToggle } from './transcript-disclosure-toggle';
import { BandDividerContext, isCompactionDivider } from './transcript-primitives';
import { groupSteps, type TurnWorkRow } from './transcript-rows';
import { chooseWork, slideAfterWords, thoughtWords, toolsUsedWords, type WorkingLine } from './working-line';

/** What the line says once its work is over: what woke its turn, how many tools it used. */
function turnWorkLabel(row: TurnWorkRow): string {
  if (row.thoughts) return thoughtWords();
  const { tools = 0 } = row;
  const { agent = 0, shell = 0, other = 0 } = row.woke ?? {};
  const said = [
    agent > 0 ? t('{{count}} agent replies', { count: agent }) : '',
    shell > 0 ? t('{{count}} commands finished', { count: shell }) : '',
    other > 0 ? t('{{count}} background tasks', { count: other }) : '',
    tools > 0 ? toolsUsedWords(tools) : '',
  ].filter(Boolean);
  return said.join(' · ') || t('Complete');
}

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

/** The one line of a stretch of a turn's work, which opens it: what goes on there while the turn is at work in it. */
export const TurnWorkLine = memo(function TurnWorkLine({ row, line }: { row: TurnWorkRow; line?: WorkingLine }) {
  const button = useRef<HTMLButtonElement | null>(null);
  const said = useRef<HTMLSpanElement | null>(null);
  const saidId = useId();
  const landing = useRef<(() => void) | null>(null);
  const land = useCallback(() => {
    const landed = landing.current;
    landing.current = null;
    landed?.();
  }, []);
  // biome-ignore lint/correctness/useExhaustiveDependencies: each change of `open` is a toggle landing
  useLayoutEffect(land, [row.open, land]);
  useEffect(() => land, [land]);
  // The working line sees to it itself: its words change without this one drawn again.
  useLayoutEffect(() => {
    if (!line) slideAfterWords(button.current);
  });
  const toggle = () => {
    land();
    landing.current = announceDisclosureToggle(button.current, !row.open, true);
    // What holds the focus goes with the rows, and Safari leaves it there as a button is pressed.
    button.current?.focus({ preventScroll: true });
    chooseWork(row.rows.map(({ key }) => [key, !row.open]));
  };
  const divider = useMemo(() => {
    const last = row.rows.findLast((own) => own._tag === 'AssistantPart' && isCompactionDivider(own.item));
    return last?._tag === 'AssistantPart' ? String(last.item.id ?? last.key) : '';
  }, [row.rows]);
  const title = line ? (
    <BandDividerContext.Provider value={divider}>{line(said)}</BandDividerContext.Provider>
  ) : (
    <span className="tool-title tool-activity-title">
      <b>{turnWorkLabel(row)}</b>
    </span>
  );
  return (
    <div className="live-activity-slot" data-busy="true">
      <div className="tool-activity turn-work" data-surface="desktop" data-open={row.open ? 'true' : 'false'}>
        {line && <span className="sr-only" role="status" id={saidId} ref={said} />}
        <button
          ref={button}
          type="button"
          className="tool-header tool-activity-header"
          onPointerDown={(event) => event.stopPropagation()}
          onClick={toggle}
          aria-expanded={row.open}
          aria-labelledby={line ? saidId : undefined}
        >
          {title}
          <FoldedFindHint folded={!row.open} text={() => findText(row)} />
          <span className="tool-chevron" aria-hidden="true">
            <ChevronRight size={16} />
          </span>
        </button>
      </div>
    </div>
  );
});

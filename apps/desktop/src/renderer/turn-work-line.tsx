import { ChevronRight } from 'lucide-react';
import { memo, useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef } from 'react';
import type { ReplyStyle } from '../shared/reply-style';
import { FoldedFindHint, toolItemsFindText } from './conversation-find-hint';
import { t } from './i18n';
import { useReplyStyle } from './reply-style-store';
import { formatTurnDuration } from './text-format';
import { announceDisclosureToggle } from './transcript-disclosure-toggle';
import { BandDividerContext, isCompactionDivider } from './transcript-primitives';
import { groupSteps, isThought, type TurnWorkRow } from './transcript-rows';
import { finishedTurnMs, LiveActivityIcon } from './transcript-status';
import { chooseWork, slideAfterWords, thoughtSummary, type WorkingLine } from './working-line';

/** What the line says once its work is over: how long that took, what woke its turn, how many tools it used. */
export function turnWorkLabel(row: TurnWorkRow, style: ReplyStyle): string {
  const tools = Number(row.tools) || 0;
  if (row.thoughts)
    return thoughtSummary(row.rows.flatMap((own) => (own._tag === 'ToolActivity' ? groupSteps(own) : [])));
  const elapsed = formatTurnDuration((row.end ? finishedTurnMs(row.end) : row.ms) || 0);
  const used = tools > 0 ? t('{{count}} tools used', { count: tools }) : '';
  const { agent = 0, shell = 0, other = 0 } = row.woke ?? {};
  const said = [
    elapsed ? t('Worked for {{elapsed}}', { elapsed }) : '',
    agent > 0 ? t('{{count}} agent replies', { count: agent }) : '',
    shell > 0 ? t('{{count}} commands finished', { count: shell }) : '',
    other > 0 ? t('{{count}} background tasks', { count: other }) : '',
    style === 'concise' ? used : '',
  ].filter(Boolean);
  return said.join(' · ') || used || t('Complete');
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

/** The one line of a stretch of a turn's work, which opens it: the working line while the turn is at work there. */
export const TurnWorkLine = memo(function TurnWorkLine({ row, line }: { row: TurnWorkRow; line?: WorkingLine }) {
  const style = useReplyStyle();
  const button = useRef<HTMLButtonElement | null>(null);
  const said = useRef<HTMLSpanElement | null>(null);
  const saidId = useId();
  const markId = useId().replace(/:/g, '');
  const worked = useRef(false);
  if (line) worked.current = true;
  const landing = useRef<(() => void) | null>(null);
  const land = useCallback(() => {
    const landed = landing.current;
    landing.current = null;
    landed?.();
  }, []);
  // biome-ignore lint/correctness/useExhaustiveDependencies: each change of `open` is a toggle landing
  useLayoutEffect(land, [row.open, land]);
  useEffect(() => land, [land]);
  useLayoutEffect(() => slideAfterWords(button.current));
  const toggle = () => {
    land();
    landing.current = announceDisclosureToggle(button.current, !row.open);
    // What holds the focus goes with the rows, and Safari leaves it there as a button is pressed.
    button.current?.focus({ preventScroll: true });
    chooseWork(row.rows.map(({ key }) => [key, !row.open]));
  };
  const divider = useMemo(() => {
    const last = row.rows.findLast((own) => own._tag === 'AssistantPart' && isCompactionDivider(own.item));
    return last?._tag === 'AssistantPart' ? String(last.item.id ?? last.key) : '';
  }, [row.rows]);
  // Its provider keeps the words of a redacted thought to itself: a line over those alone opens nothing.
  const plain = row.rows.every(
    (own) => own._tag === 'ToolActivity' && groupSteps(own).every((step) => isThought(step) && step.redacted === true)
  );
  const title = line ? (
    <BandDividerContext.Provider value={divider}>{line(said)}</BandDividerContext.Provider>
  ) : (
    <>
      {worked.current && (
        <span className="turn-work-mark" aria-hidden="true">
          <LiveActivityIcon gradientId={markId} />
        </span>
      )}
      <span className="tool-title tool-activity-title turn-work-words" data-changed={worked.current ? '' : undefined}>
        <b>{turnWorkLabel(row, style)}</b>
      </span>
    </>
  );
  return (
    <div className="live-activity-slot" data-busy="true">
      <div className="tool-activity turn-work" data-surface="desktop" data-open={row.open ? 'true' : 'false'}>
        {line && <span className="sr-only" role="status" id={saidId} ref={said} />}
        {plain ? (
          <div
            className="tool-header tool-activity-header"
            data-disclosure="false"
            aria-hidden={line ? true : undefined}
          >
            {title}
          </div>
        ) : (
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
        )}
      </div>
    </div>
  );
});

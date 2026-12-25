import { Timer } from 'lucide-react';
import { type RefObject, useRef } from 'react';
import { type StepGlyph, StepRing } from '../AgentTodoMark';
import { t } from '../i18n';
import { IslandColumnSizer, IslandPanelFoot, IslandPanelHead } from '../IslandPanelFoot';
import { HeadFigures, StateMark, widestClocks } from '../island-marks';
import { PROMPT_LANDING_TOP } from '../prompt-nav-model';
import { defaultSessionLaneStore, useSessionLaneSelector } from '../session-lane-store';
import { formatCompactElapsed, formatElapsedOrZero, formatTurnDuration } from '../text-format';
import { requestReaderReturn } from '../transcript-jump';
import { personWaitMs } from '../transcript-status';
import { useClock } from '../use-clock';
import { useWholeRowList } from '../whole-row-list';
import type { ComposerPanelProps } from './contract';
import { type AskedTurn, conversationTurnsOf, type RunningTurn, sameConversationTurns } from './time-turns';

/** The conversation's turns, `running` with the clock last known while the session works and no spinner names one (between
 *  two phases), and none once that turn's own end is here. */
function useConversationTurns(sessionId: string) {
  const now = useSessionLaneSelector(sessionId, conversationTurnsOf, defaultSessionLaneStore, sameConversationTurns);
  const held = useRef<{ sessionId: string; running: RunningTurn | null }>({ sessionId, running: null });
  if (held.current.sessionId !== sessionId || !now.busy || now.running) {
    held.current = { sessionId, running: now.running };
  }
  const { running } = held.current;
  return { ...now, running: running && now.endedAt <= running.startedAt ? running : null };
}

/** How long `running` has worked so far; 0 for none. Its clock is the caller's: a second passing draws that alone. */
function useRunningMs(running: RunningTurn | null, place: RefObject<Element | null>): number {
  const clock = useClock(running !== null && running.pausedSince === 0, place);
  if (!running) return 0;
  const until = running.pausedSince || clock;
  return Math.max(0, until - running.startedAt - personWaitMs(running, until));
}

function TurnTime({ ms, running }: { ms: number | null; running: RunningTurn | null }) {
  const place = useRef<HTMLTimeElement>(null);
  const now = useRunningMs(running, place);
  return (
    <time ref={place} className="agent-activity-elapsed" data-state={running ? 'running' : undefined}>
      {formatCompactElapsed((ms ?? 0) + now)}
    </time>
  );
}

/** The time of every turn listed, the running one's with it. */
function TotalTime({ ms, running }: { ms: number; running: RunningTurn | null }) {
  const place = useRef<HTMLSpanElement>(null);
  const total = formatTurnDuration(ms + useRunningMs(running, place)) || formatElapsedOrZero(0);
  return (
    <span ref={place} className="composer-readout-item">
      {t('{{time}} in all', { time: total })}
    </span>
  );
}

function askText(turn: AskedTurn, older: boolean): string {
  if (turn.ask === null && older) return t('Previous messages');
  return turn.ask || t('Message');
}

function TurnRow({
  turn,
  older,
  live,
  running,
  onOpen,
}: {
  turn: AskedTurn;
  older: boolean;
  live: boolean;
  running: RunningTurn | null;
  onOpen(position: string): void;
}) {
  const { position } = turn;
  const text = askText(turn, older);
  const glyph: StepGlyph | null = live ? 'active' : turn.end;
  return (
    <div className="composer-island-agent-item">
      <button
        type="button"
        className="schedules-row workflows-agent-summary-row agent-pool-row"
        title={text}
        disabled={position === undefined}
        onClick={() => {
          if (position !== undefined) onOpen(position);
        }}
      >
        <span className="agent-row-ring" aria-hidden="true">
          <StepRing fraction={live ? 1 : 0} glyph={glyph} />
        </span>
        <span className="schedules-row-copy agent-pool-heading">
          <b className="agent-pool-name">{text}</b>
        </span>
        <span className="agent-activity-status">
          {(turn.ms !== null || running) && <TurnTime ms={turn.ms} running={running} />}
        </span>
      </button>
    </div>
  );
}

/** Newest first: only that one can still run (`live`). */
function TurnList({
  turns,
  live,
  running,
  ...row
}: Omit<Parameters<typeof TurnRow>[0], 'turn'> & { turns: AskedTurn[] }) {
  const list = useRef<HTMLDivElement>(null);
  useWholeRowList(list);
  const rows = turns.map((turn, index) => {
    const last = index === turns.length - 1;
    return <TurnRow key={turn.key} turn={turn} live={live && last} running={last ? running : null} {...row} />;
  });
  return (
    // biome-ignore lint/a11y/useSemanticElements: a fieldset's default border and padding would change the list.
    <div
      ref={list}
      className="composer-island-pbody composer-island-jobs composer-island-agents schedules-list agent-pool-list"
      role="group"
      aria-label={t('Working time')}
    >
      {rows.reverse()}
      <IslandColumnSizer labels={widestClocks()} />
    </div>
  );
}

/** The conversation's turns, newest first, each with the time it worked; a press goes to its message. */
export default function TimePanel({ sessionId, close }: ComposerPanelProps) {
  const { turns, older, busy, running } = useConversationTurns(sessionId);
  // The newest turn runs; one just sent has no clock yet.
  const live = running !== null || (busy && turns.at(-1)?.end === null);
  const known = turns.flatMap(({ ms }) => (ms === null ? [] : [ms]));
  const timed = known.length > 0 || running !== null;
  const open = (position: string) => {
    close();
    requestReaderReturn(sessionId, { position, top: PROMPT_LANDING_TOP });
  };
  return (
    <>
      <IslandPanelHead
        chip={
          <>
            <Timer size={14} className="composer-island-seg-icon" aria-hidden="true" />
            {t('Working time')}
            <HeadFigures count={turns.length} mark={live && <StateMark working />} />
          </>
        }
        onClose={close}
      />
      {turns.length > 0 && <TurnList turns={turns} older={older} live={live} running={running} onOpen={open} />}
      {turns.length > 0 && (
        <IslandPanelFoot>
          <span className="composer-usage-readout composer-island-summary">
            <span className="composer-readout-item">
              {older
                ? t('{{count}} recent turns', { count: turns.length })
                : t('{{count}} turns', { count: turns.length })}
              {timed && (
                <span className="composer-readout-sep" aria-hidden="true">
                  ·
                </span>
              )}
            </span>
            {timed && <TotalTime ms={known.reduce((sum, ms) => sum + ms, 0)} running={running} />}
          </span>
        </IslandPanelFoot>
      )}
    </>
  );
}

import { Clock, MoreHorizontal } from 'lucide-react';
import { type RefObject, useId, useRef, useState, useSyncExternalStore } from 'react';
import { agentHomeSessionId } from '../../shared/core-src/runtime/agent/orchestrator/session/agent-home.mjs';
import { StepRing } from '../AgentTodoMark';
import { automationAgentOf, routinePausedText } from '../automation-agent-picker';
import { nextRunPhrase, useMinuteTick } from '../composer-routine-readout';
import { useConversationRuns } from '../conversation-run-store';
import { showDesktopToast, showErrorToast } from '../desktop-toasts';
import { errorSummary } from '../ErrorNotice';
import { t } from '../i18n';
import { IslandPanelHead } from '../IslandPanelFoot';
import { HeadFigures, StateMark } from '../island-marks';
import { localizeCodedError } from '../localized-error';
import { record, rows } from '../record-utils';
import { NEW_SCHEDULE_REQUEST_EVENT } from '../routine-editor-request';
import { relativeTime } from '../routine-list-item';
import { routinePaused, sortByNextRun } from '../routine-sideview-model';
import { type RoutineRow, scheduleRows } from '../routines-model';
import { useSidebarReferences } from '../sidebar-reference-cache';
import { useSurfaceActive } from '../surface-activity';
import { useSidebarCapabilityRunner } from '../use-sidebar-capability-runner';
import { useWholeRowList } from '../whole-row-list';
import { requestOpenSession } from '../worktree-session-events';
import type { ComposerPanelProps } from './contract';
import './schedule.css';

const SCHEDULE_KEYS = ['channelSetup'] as const;

/** The app shell shows the Schedules page at this; its editor opens only for a bot asked for (requestNewSchedule). */
const openSchedulesPage = () => window.dispatchEvent(new window.Event(NEW_SCHEDULE_REQUEST_EVENT));
/** A run and a switch can change background sessions, which the Sessions list then reads. */
const refreshSessions = () => window.dispatchEvent(new window.Event('mixdog:sessions-refresh'));

const hasFailed = (row: RoutineRow) =>
  row.deliveryFailed !== null || row.pausedAfter !== null || row.last?.ok === false;

/** Why it failed or does not run, as far as the core tells: it keeps no reason of a run that failed, so that one is known
 *  only of a run started here (`refusal`). */
function reasonOf(row: RoutineRow, refusal = ''): string {
  const held = row.source.ownerProblem || row.pausedAfter !== null;
  const undelivered = row.deliveryFailed && (row.deliveryFailed.error || t('result not delivered'));
  return [held ? routinePausedText(row.source, row.pausedAfter) : '', refusal || undelivered]
    .filter(Boolean)
    .join(' · ');
}

/** How its last run ended, and when the next one is. */
function ScheduleState({ row, running }: { row: RoutineRow; running: boolean }) {
  if (running) {
    return (
      <span className="agent-activity-elapsed" data-state="running">
        {t('Island: Running')}
      </span>
    );
  }
  const failed = hasFailed(row);
  const next = routinePaused(row.source) ? t('Paused') : row.nextAt !== null && nextRunPhrase(row.nextAt);
  const at = row.last ? relativeTime(row.last.at) : undefined;
  return (
    <>
      {failed && (
        <span className="agent-activity-elapsed" data-state="failed" title={at}>
          {t('Failed')}
        </span>
      )}
      {!failed && row.last && (
        <span className="agent-row-steps" title={at}>
          {t('Success')}
        </span>
      )}
      {(failed || row.last) && next && (
        <span className="agent-row-meta-sep" aria-hidden="true">
          ·
        </span>
      )}
      {next && <span className="agent-activity-elapsed">{next}</span>}
    </>
  );
}

function ScheduleSign({ row, running }: { row: RoutineRow; running: boolean }) {
  if (running) return <StepRing fraction={1} glyph="active" />;
  return hasFailed(row) ? <span className="composer-readout-dot" /> : <Clock size={14} />;
}

interface ScheduleItemProps {
  row: RoutineRow;
  running: boolean;
  reason: string;
  open: boolean;
  /** Null: nothing can be started now. */
  onRun: (() => void) | null;
  onToggle: (() => void) | null;
  /** Null without a bot to open, or in that bot's own chat. */
  onOpenChat: (() => void) | null;
  onOpenPage(): void;
  onUnfold(open: boolean): void;
}

/** One line: a press opens the Schedules page, and the mark at its end unfolds what can be done with it. */
function ScheduleItem({
  row,
  running,
  reason,
  open,
  onRun,
  onToggle,
  onOpenChat,
  onOpenPage,
  onUnfold,
}: ScheduleItemProps) {
  const actionsId = useId();
  const more = useRef<HTMLButtonElement>(null);
  const label = t('Actions for {{title}}', { title: row.name });
  const act = (action: (() => void) | null) => () => {
    more.current?.focus({ preventScroll: true });
    onUnfold(false);
    action?.();
  };
  return (
    // biome-ignore lint/a11y/useSemanticElements: tag must stay a div; <li> would bring list styling into the row's grid
    <div className="composer-island-agent-item" role="listitem">
      <button
        type="button"
        className="schedules-row workflows-agent-summary-row agent-pool-row"
        title={t('Open schedules')}
        onClick={onOpenPage}
      >
        <span className="agent-row-ring" aria-hidden="true">
          <ScheduleSign row={row} running={running} />
        </span>
        <span className="schedules-row-copy">
          <span className="agent-pool-heading">
            <b className="agent-pool-name">{row.name}</b>
          </span>
          {reason && !running && <small className="composer-schedule-reason">{reason}</small>}
        </span>
        <span className="agent-activity-status">
          <ScheduleState row={row} running={running} />
        </span>
      </button>
      <button
        ref={more}
        type="button"
        className="composer-island-button composer-island-row-dismiss composer-schedule-more"
        data-icon="more"
        aria-label={label}
        title={label}
        aria-expanded={open}
        aria-controls={open ? actionsId : undefined}
        onClick={() => onUnfold(!open)}
      >
        <MoreHorizontal size={14} aria-hidden="true" />
      </button>
      {open && (
        // biome-ignore lint/a11y/useSemanticElements: a fieldset is no part of the row's grid
        <div id={actionsId} className="composer-schedule-actions" role="group" aria-label={label}>
          <button type="button" className="composer-island-button" disabled={!onRun} onClick={act(onRun)}>
            {t('Run now')}
          </button>
          <button type="button" className="composer-island-button" disabled={!onToggle} onClick={act(onToggle)}>
            {row.enabled ? t('Pause routine') : t('Resume routine')}
          </button>
          {onOpenChat && (
            <button type="button" className="composer-island-button" onClick={onOpenChat}>
              {t('Open chat')}
            </button>
          )}
        </div>
      )}
    </div>
  );
}

function ScheduleList({ items }: { items: (Omit<ScheduleItemProps, 'open' | 'onUnfold'> & { key: string })[] }) {
  const list: RefObject<HTMLDivElement | null> = useRef(null);
  useWholeRowList(list);
  const [unfolded, setUnfolded] = useState('');
  return (
    // biome-ignore lint/a11y/useSemanticElements: tag must stay a div; <ul> would bring list styling into the grid
    <div
      ref={list}
      className="composer-island-pbody composer-island-jobs composer-island-agents schedules-list agent-pool-list"
      role="list"
      aria-label={t('Schedules')}
    >
      {items.map(({ key, ...item }) => (
        <ScheduleItem key={key} {...item} open={unfolded === key} onUnfold={(open) => setUnfolded(open ? key : '')} />
      ))}
    </div>
  );
}

/** The schedule a panel of this window runs: the run goes on when its panel closes, and the next one opened waits on it too. */
let inFlight = '';
const inFlightListeners = new Set<() => void>();
const setInFlight = (name: string) => {
  inFlight = name;
  for (const listener of inFlightListeners) listener();
};
const followInFlight = (listener: () => void) => {
  inFlightListeners.add(listener);
  return () => void inFlightListeners.delete(listener);
};

/** Runs a schedule at once, as the Schedules page does: one at a time, its end told by a toast. */
function useRunNow(completeMutation: (mutation: string) => Promise<void>) {
  const started = useSyncExternalStore(followInFlight, () => inFlight);
  const [refusals, setRefusals] = useState<Readonly<Record<string, string>>>({});
  const runNow = async (name: string) => {
    if (inFlight) return;
    setInFlight(name);
    setRefusals(({ [name]: _before, ...others }) => others);
    try {
      await window.mixdogDesktop.invokeCapability({ capability: 'runScheduleNow', args: [name] });
      showDesktopToast(t('"{{name}}" finished. Its result is in the bot\'s chat.', { name }), 'success');
      refreshSessions();
    } catch (reason) {
      setRefusals((others) => ({ ...others, [name]: errorSummary(reason) }));
      showErrorToast(localizeCodedError(reason) || t('Couldn\'t run "{{name}}".', { name }), reason, {
        scope: `schedule:run:${name}`,
      });
    } finally {
      setInFlight('');
      void completeMutation('runScheduleNow');
    }
  };
  return { started, refusals, runNow };
}

/** The app's schedules, whoever owns them: what runs now, then the soonest next. */
export default function SchedulePanel({ sessionId, readOnly, close }: ComposerPanelProps) {
  const active = useSurfaceActive();
  const api = window.mixdogDesktop;
  const { values, loading, error, completeMutation } = useSidebarReferences(api, SCHEDULE_KEYS, active);
  const { schedules: inCatalog } = useConversationRuns();
  const { pending, run } = useSidebarCapabilityRunner({
    api,
    completeMutation,
    toastScope: 'schedule',
    onSuccess: refreshSessions,
  });
  const { started, refusals, runNow } = useRunNow(completeMutation);
  const schedules = scheduleRows(sortByNextRun(rows(record(values.channelSetup).schedules)));
  useMinuteTick(active && schedules.some((row) => row.nextAt !== null));

  const isRunning = (row: RoutineRow) => inCatalog.has(row.name) || started === row.name;
  const runs = schedules.filter(isRunning);
  const locked = readOnly || loading || pending !== '';
  const leave = (open: () => void) => () => {
    close();
    open();
  };
  const items = [...runs, ...schedules.filter((row) => !isRunning(row))].map((row) => {
    const chat = row.source.ownerProblem ? '' : agentHomeSessionId(automationAgentOf(row.source));
    const running = isRunning(row);
    return {
      key: row.name,
      row,
      running,
      reason: reasonOf(row, refusals[row.name]),
      onRun: locked || running || started !== '' ? null : () => void runNow(row.name),
      onToggle: locked ? null : () => void run('setScheduleEnabled', [row.name, !row.enabled], 'toast'),
      onOpenChat: chat && chat !== sessionId ? leave(() => requestOpenSession(chat)) : null,
      onOpenPage: leave(openSchedulesPage),
    };
  });
  return (
    <>
      <IslandPanelHead
        chip={
          <>
            <Clock size={14} className="composer-island-seg-icon" aria-hidden="true" />
            {t('Schedules')}
            <HeadFigures count={schedules.length} mark={runs.length > 0 && <StateMark working />} />
          </>
        }
        onClose={close}
      />
      {error && (
        <p className="composer-schedule-notice" role="status">
          {t('Could not refresh the schedule list.')}
        </p>
      )}
      {items.length > 0 && <ScheduleList items={items} />}
      {items.length === 0 && !loading && !error && <div className="composer-island-pbody">{t('No schedules.')}</div>}
    </>
  );
}

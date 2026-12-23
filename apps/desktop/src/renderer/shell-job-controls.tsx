import { useCallback, useRef, useState } from 'react';
import {
  shellCommandTitle,
  shellFinishedLabel,
  shellFinishedOk,
  shellRowAction,
  shellStopOutcome,
  type JobRow,
  type ShellStopState,
} from './background-jobs-model';
import { confirmText } from './confirm-text';
import { confirmAction } from './app-confirm';
import { t } from './i18n';
import { MxIcon } from './MxIcon';
import { formatCompactElapsed } from './text-format';
import { useClock } from './use-clock';

type ShellKind = 'stop' | 'release';
// `held`: the stop was asked of a row already reported unconfirmed (it ends
// the survivors), so it stays visible instead of turning into a release.
type ShellRequest = { kind: ShellKind; state: NonNullable<ShellStopState>; held?: boolean };

async function requestShellJob(
  sessionId: string,
  taskId: string,
  kind: ShellKind
): Promise<ReturnType<typeof shellStopOutcome>> {
  try {
    if (kind === 'release') {
      return (await window.mixdogDesktop.releaseShellJob?.(sessionId, taskId))?.released === true ? 'done' : 'failed';
    }
    return shellStopOutcome(await window.mixdogDesktop.stopShellJob?.(sessionId, taskId));
  } catch {
    return 'failed';
  }
}

/** Stop requests per shell row. A row stays "stopping" until the shell-jobs
 *  status lists it as finished (the row then reads Stopped and Dismiss), or
 *  until the request fails, which keeps it running and offers a retry. A row
 *  whose termination is unconfirmed offers both Stop (ends its surviving
 *  processes) and Release anyway — released only after the user confirms that
 *  its processes may still be running. */
export function useShellStops(sessionId: string) {
  const [stops, setStops] = useState<Record<string, ShellRequest>>({});
  // A pending or failed *stop* is moot once the host reports the row's
  // termination unconfirmed; only a release request, or a stop asked of an
  // already unconfirmed row, keeps that row busy.
  const stopOf = (row: JobRow): ShellStopState => {
    const request = stops[row.key];
    if (row.finished || !request) return undefined;
    if (request.kind === 'stop' && row.terminationUnconfirmed && !request.held) return undefined;
    return request.state;
  };
  // A held row whose release (not a stop) is in flight or failed.
  const releasingOf = (row: JobRow): boolean => row.terminationUnconfirmed === true && stops[row.key]?.kind !== 'stop';
  const stop = useCallback(
    async (row: JobRow, requested?: ShellKind) => {
      if (!row.taskId) return;
      const kind: ShellKind = requested ?? (row.terminationUnconfirmed ? 'release' : 'stop');
      if (
        kind === 'release' &&
        row.terminationUnconfirmed &&
        !(await confirmAction(
          t(
            'Release {{command}} anyway? Its processes may still be running; the folder will no longer be protected from them.',
            { command: confirmText(row.label) }
          ),
          { danger: true, confirmLabel: t('Release anyway') }
        ))
      )
        return;
      const held = kind === 'stop' && row.terminationUnconfirmed === true;
      setStops((current) => ({ ...current, [row.key]: { kind, state: 'stopping', held } }));
      const outcome = await requestShellJob(sessionId, row.taskId, kind);
      // A stop of a held row that is not confirmed fails visibly, so Release
      // anyway stays reachable.
      if (outcome === 'unconfirmed' && !held)
        setStops((current) => ({ ...current, [row.key]: { kind, state: 'unconfirmed', held } }));
      else if (outcome !== 'done') setStops((current) => ({ ...current, [row.key]: { kind, state: 'failed', held } }));
    },
    [sessionId]
  );
  return { stopOf, releasingOf, stop };
}

/** A finished shell's status mark: done (exit 0), cancelled (stopped) or failed. */
function finishedState(row: JobRow): 'done' | 'cancelled' | 'failed' {
  if (row.status === 'cancelled') return 'cancelled';
  return shellFinishedOk(row) ? 'done' : 'failed';
}

/** A running shell's time; it ticks here, so a second re-renders neither its row nor its list. */
export function ShellElapsed({
  startedAt,
  className = 'agent-activity-elapsed',
}: {
  startedAt: number;
  className?: string;
}) {
  const place = useRef<HTMLTimeElement>(null);
  const clock = useClock(startedAt > 0, place);
  return (
    <time ref={place} className={className} data-state="running" title={t('Island: Running')}>
      {formatCompactElapsed(startedAt > 0 ? clock - startedAt : 0)}
    </time>
  );
}

/** A shell row's icon, command title (a stop error under it) and status. */
export function ShellJobContent({
  row,
  stop,
  releasing = row.terminationUnconfirmed === true,
}: {
  row: JobRow;
  stop: ShellStopState;
  releasing?: boolean;
}) {
  return (
    <>
      <span className="sidebar-resource-icon" aria-hidden="true">
        <MxIcon name="shell-prompt" size={16} />
      </span>
      <span className="schedules-row-copy">
        <span className="agent-pool-heading">
          {/* The whole command and where it runs are on hover. */}
          <b
            className="agent-pool-name composer-island-shell-command"
            title={row.cwd ? `${row.label}\n${row.cwd}` : row.label}
          >
            {shellCommandTitle(row.label)}
          </b>
        </span>
        {stop === 'failed' && (
          <small className="composer-island-row-error" role="alert">
            {releasing ? t("Couldn't release") : t("Island: Couldn't stop")}
          </small>
        )}
      </span>
      <span className="agent-activity-status">
        {row.finished ? (
          <span className="agent-activity-elapsed" data-state={finishedState(row)}>
            {shellFinishedLabel(row)}
          </span>
        ) : row.terminationUnconfirmed || stop === 'unconfirmed' ? (
          <span
            className="agent-activity-elapsed"
            data-state="unconfirmed"
            title={t('The kill was sent, but not every process is confirmed gone; the folder stays locked.')}
          >
            {t('Termination unconfirmed')}
          </span>
        ) : (
          <ShellElapsed startedAt={row.startedAt} />
        )}
      </span>
    </>
  );
}

/** The shell row's trailing buttons: Stop, Stopping…, Retry, or Dismiss. A
 *  held row (termination unconfirmed) offers Release anyway and Stop (which
 *  ends its surviving processes); after a failed stop, Retry in place of Stop. */
export function ShellRowButton({
  row,
  stop,
  releasing = row.terminationUnconfirmed === true,
  onStop,
  onDismiss,
}: {
  row: JobRow;
  stop: ShellStopState;
  releasing?: boolean;
  onStop(row: JobRow, kind?: ShellKind): void;
  onDismiss(row: JobRow): void;
}) {
  const action = shellRowAction(row, stop);
  const label = {
    stop: t('Stop'),
    stopping: releasing ? t('Releasing…') : t('Island: Stopping…'),
    retry: t('Retry'),
    dismiss: t('Dismiss'),
    release: t('Release anyway'),
  }[action];
  const held = row.terminationUnconfirmed === true;
  // Stop and Dismiss are a row's everyday buttons: a mark in one column. The
  // rarer ones (Stopping…, Retry, Release anyway) say what they do.
  const button = (text: string, onClick: () => void, disabled = false, icon?: 'stop' | 'close-small') => (
    <button
      key={text}
      type="button"
      className="composer-island-button composer-island-row-dismiss"
      data-icon={icon}
      aria-label={disabled ? undefined : `${text}: ${row.label}`}
      title={icon ? text : undefined}
      disabled={disabled}
      onClick={onClick}
    >
      {/* Stop's filled square at the 12px state marks' size: at 16 it outweighed the row's clock. */}
      {icon ? <MxIcon name={icon} size={icon === 'stop' ? 12 : 16} /> : text}
    </button>
  );
  if (action === 'release') {
    return (
      <>
        {button(label, () => onStop(row, 'release'))}
        {button(t('Stop'), () => onStop(row, 'stop'), false, 'stop')}
      </>
    );
  }
  if (action === 'retry' && held && !releasing) {
    return (
      <>
        {button(t('Release anyway'), () => onStop(row, 'release'))}
        {button(label, () => onStop(row, 'stop'))}
      </>
    );
  }
  const heldKind: ShellKind = releasing ? 'release' : 'stop';
  const icons: Partial<Record<typeof action, 'stop' | 'close-small'>> = { stop: 'stop', dismiss: 'close-small' };
  return button(
    label,
    () => (action === 'dismiss' ? onDismiss(row) : onStop(row, held ? heldKind : undefined)),
    action === 'stopping',
    icons[action]
  );
}

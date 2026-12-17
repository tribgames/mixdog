import { ChevronRight } from 'lucide-react';
import { type ComponentProps, useEffect, useMemo, useRef } from 'react';
import { shellFinishedLabel, type JobRow, type ShellStopState } from './background-jobs-model';
import { useWholeRowList } from './whole-row-list';
import { ShellJobContent, ShellRowButton, useShellStops } from './shell-job-controls';
import { ShellJobOutputView } from './ShellJobOutputView';
import { t } from './i18n';
import { ClearFinishedButton, IslandColumnSizer, IslandPanelHead } from './IslandPanelFoot';
import { dismissShellRows } from './session-jobs';
import { MxIcon } from './MxIcon';
import { useClock } from './use-clock';
import { HeadFigures, jobsTabMark, widestClocks } from './island-marks';

export function ShellJobItem({
  row,
  clock,
  stop,
  releasing,
  onStop,
  onDismiss,
  onSelect,
}: {
  row: JobRow;
  clock: number;
  stop: ShellStopState;
  releasing: boolean;
  onStop: ComponentProps<typeof ShellRowButton>['onStop'];
  onDismiss(row: JobRow): void;
  onSelect?(row: JobRow): void;
}) {
  const selectable = Boolean(onSelect && row.taskId);
  return (
    <li
      className="composer-island-row"
      data-finished={row.finished ? 'true' : undefined}
      data-selectable={selectable ? 'true' : undefined}
      data-shell-task-id={row.taskId || undefined}
      tabIndex={selectable ? 0 : undefined}
      role={selectable ? 'button' : undefined}
      aria-label={selectable ? t('{{command}} output', { command: row.label }) : undefined}
      onClick={
        selectable
          ? (event) => {
              if (event.target instanceof Element && event.target.closest('button')) return;
              onSelect?.(row);
            }
          : undefined
      }
      onKeyDown={
        selectable
          ? (event) => {
              if (event.target !== event.currentTarget) return;
              if (event.key === 'Enter' || event.key === ' ') {
                event.preventDefault();
                onSelect?.(row);
              }
            }
          : undefined
      }
    >
      <ShellJobContent row={row} clock={clock} stop={stop} releasing={releasing} />
      {/* One grid cell for the row's chevron and trailing button(s). */}
      <span className="composer-island-row-actions">
        {selectable ? <ChevronRight size={14} className="composer-island-shell-chevron" aria-hidden="true" /> : null}
        <ShellRowButton row={row} stop={stop} releasing={releasing} onStop={onStop} onDismiss={onDismiss} />
      </span>
    </li>
  );
}

/** Every word a shell row's state column can read besides its clock (ShellJobContent): how it finished, or that
 *  its stop is not confirmed. */
export function shellStateWords(): string[] {
  const finished = [{ status: 'cancelled' as const }, { exitCode: 0 }, { exitCode: 1 }].map(shellFinishedLabel);
  return [...new Set([...finished, t('Termination unconfirmed')])];
}

/** Everything a shell row's state column can read (ShellJobContent). */
function shellStateLabels(): string[] {
  return [...widestClocks(), ...shellStateWords()];
}

export function ClearShellsButton({
  sessionId,
  shells,
  shellKeys,
  onClear,
}: {
  sessionId: string;
  shells: JobRow[];
  shellKeys: ReadonlySet<string> | null;
  onClear?(finished: JobRow[]): void;
}) {
  const finished = shells.filter((row) => row.finished);
  if (!finished.length) return null;
  return (
    <ClearFinishedButton
      onClick={() => {
        dismissShellRows(sessionId, finished, shellKeys);
        onClear?.(finished);
      }}
    />
  );
}

export function ShellsPanel({
  sessionId,
  shells,
  shellKeys,
  selectedJob,
  onSelectJob,
  onClose,
}: {
  sessionId: string;
  shells: JobRow[];
  shellKeys: ReadonlySet<string> | null;
  selectedJob: JobRow | null;
  onSelectJob(row: JobRow | null): void;
  onClose(): void;
}) {
  const onDismiss = (row: JobRow) => dismissShellRows(sessionId, [row], shellKeys);
  const clock = useClock(true);
  const list = useRef<HTMLUListElement>(null);
  const restoreTaskIdRef = useRef<string>('');
  useWholeRowList(list);
  const { stopOf, releasingOf, stop } = useShellStops(sessionId);
  const activeJob = useMemo(() => {
    if (!selectedJob) return null;
    return shells.find((row) => row.taskId && row.taskId === selectedJob.taskId) ?? selectedJob;
  }, [shells, selectedJob]);

  useEffect(() => {
    if (activeJob || !restoreTaskIdRef.current) return;
    const targetId = restoreTaskIdRef.current;
    restoreTaskIdRef.current = '';
    const item = Array.from(list.current?.querySelectorAll<HTMLLIElement>('[data-shell-task-id]') ?? []).find(
      (el) => el.dataset.shellTaskId === targetId
    );
    item?.focus();
  }, [activeJob]);

  if (activeJob) {
    return (
      <section className="composer-island-panel composer-island-output-panel" aria-label={t('Output')}>
        <ShellJobOutputView
          sessionId={sessionId}
          row={activeJob}
          clock={clock}
          stop={stopOf(activeJob)}
          releasing={releasingOf(activeJob)}
          onBack={() => {
            restoreTaskIdRef.current = activeJob.taskId ?? '';
            onSelectJob(null);
            if (shells.length === 0) onClose();
          }}
          onStop={stop}
          onDismiss={onDismiss}
        />
      </section>
    );
  }

  const runningShells = shells.filter((row) => !row.finished).length;
  return (
    <section className="composer-island-panel" aria-label={t('Background tasks')}>
      <IslandPanelHead
        chip={
          <>
            <MxIcon name="shell-prompt" size={14} className="composer-island-seg-icon" aria-hidden="true" />
            {t('Shell')}
            <HeadFigures count={runningShells} mark={jobsTabMark('shell', [], runningShells)} />
          </>
        }
        extra={<ClearShellsButton sessionId={sessionId} shells={shells} shellKeys={shellKeys} />}
        onClose={onClose}
      />
      <ul ref={list} className="composer-island-pbody composer-island-jobs">
        {shells.map((row) => (
          <ShellJobItem
            key={row.key}
            row={row}
            clock={clock}
            stop={stopOf(row)}
            releasing={releasingOf(row)}
            onStop={stop}
            onDismiss={onDismiss}
            onSelect={onSelectJob}
          />
        ))}
        <IslandColumnSizer element="li" labels={shellStateLabels()} />
      </ul>
    </section>
  );
}

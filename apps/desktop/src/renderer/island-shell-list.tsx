import { ChevronRight } from 'lucide-react';
import { type ComponentProps, memo, useEffect, useMemo, useRef } from 'react';
import { shellFinishedLabel, type JobRow, type ShellStopState } from './background-jobs-model';
import { useWholeRowList } from './whole-row-list';
import { ShellJobContent, ShellRowButton, useShellStops } from './shell-job-controls';
import { ShellJobOutputView } from './ShellJobOutputView';
import { t } from './i18n';
import { IslandColumnSizer, IslandPanelHead } from './IslandPanelFoot';
import { MxIcon } from './MxIcon';
import { useStableCallback } from './use-stable-callback';
import { HeadFigures, jobsTabMark, widestClocks } from './island-marks';

type ShellJobItemProps = {
  row: JobRow;
  stop: ShellStopState;
  releasing: boolean;
  onStop: ComponentProps<typeof ShellRowButton>['onStop'];
  onDismiss(row: JobRow): void;
  onSelect?(row: JobRow): void;
};

function sameFields<T extends object>(left: T, right: T): boolean {
  const keys = Object.keys(left) as (keyof T)[];
  return keys.length === Object.keys(right).length && keys.every((key) => Object.is(left[key], right[key]));
}

/** Every status update builds the rows anew: a row is the same while what it says is. */
function sameShellJobItem(previous: ShellJobItemProps, next: ShellJobItemProps): boolean {
  return sameFields(previous.row, next.row) && sameFields({ ...previous, row: next.row }, next);
}

export const ShellJobItem = memo(function ShellJobItem({
  row,
  stop,
  releasing,
  onStop,
  onDismiss,
  onSelect,
}: ShellJobItemProps) {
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
      <ShellJobContent row={row} stop={stop} releasing={releasing} />
      {/* One grid cell for the row's chevron and trailing button(s). */}
      <span className="composer-island-row-actions">
        {selectable ? <ChevronRight size={14} className="composer-island-shell-chevron" aria-hidden="true" /> : null}
        <ShellRowButton row={row} stop={stop} releasing={releasing} onStop={onStop} onDismiss={onDismiss} />
      </span>
    </li>
  );
}, sameShellJobItem);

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

export function ShellsPanel({
  sessionId,
  shells,
  selectedJob,
  onSelectJob,
  onClose,
  onDismiss,
}: {
  sessionId: string;
  shells: JobRow[];
  selectedJob: JobRow | null;
  onSelectJob(row: JobRow | null): void;
  onClose(): void;
  /** Hides a finished shell row for good. */
  onDismiss(row: JobRow): void;
}) {
  const dismiss = useStableCallback(onDismiss);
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
        onClose={onClose}
      />
      <ul ref={list} className="composer-island-pbody composer-island-jobs">
        {shells.map((row) => (
          <ShellJobItem
            key={row.key}
            row={row}
            stop={stopOf(row)}
            releasing={releasingOf(row)}
            onStop={stop}
            onDismiss={dismiss}
            onSelect={onSelectJob}
          />
        ))}
        <IslandColumnSizer element="li" labels={shellStateLabels()} />
      </ul>
    </section>
  );
}

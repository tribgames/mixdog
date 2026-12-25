import { Clock } from 'lucide-react';
import { type ComposerElementProps, ElementSegment } from './composer-element-parts';
import { nextRunPhrase, useMinuteTick } from './composer-routine-readout';
import { useConversationRuns } from './conversation-run-store';
import { t } from './i18n';
import { StateMark } from './island-marks';
import { record, rows } from './record-utils';
import { relativeTime } from './routine-list-item';
import { type RoutineRow, scheduleRows } from './routines-model';
import { useSidebarReferences } from './sidebar-reference-cache';
import { useSurfaceActive } from './surface-activity';

const SCHEDULE_KEYS = ['channelSetup'] as const;

const failedLast = (row: RoutineRow) => row.pausedAfter !== null || row.last?.ok === false;

/** What the element says beside its icon: when the next one runs, that one failed, that one runs now. */
export function ScheduleValue({
  compact,
  nextAt,
  failed = false,
  running = false,
}: {
  compact: boolean;
  nextAt: number | null;
  failed?: boolean;
  running?: boolean;
}) {
  const next = nextAt !== null && (compact ? relativeTime(nextAt) : nextRunPhrase(nextAt));
  const words = next || (compact ? '' : t('Schedules'));
  return (
    <>
      {words && <span>{words}</span>}
      {failed && <span className="composer-readout-dot" aria-hidden="true" />}
      {running && <StateMark working />}
    </>
  );
}

/** The app's schedules, whoever owns them. */
export function ScheduleElement({ compact }: ComposerElementProps) {
  const active = useSurfaceActive();
  const { values } = useSidebarReferences(window.mixdogDesktop, SCHEDULE_KEYS, active);
  const { schedules: running } = useConversationRuns();
  const schedules = scheduleRows(rows(record(values.channelSetup).schedules));
  let next: RoutineRow | null = null;
  for (const row of schedules) {
    if (row.nextAt !== null && (next?.nextAt == null || row.nextAt < next.nextAt)) next = row;
  }
  const nextAt = next?.nextAt ?? null;
  useMinuteTick(active && nextAt !== null);
  if (schedules.length === 0) return null;
  const failed = schedules.find(failedLast);
  const runs = schedules.filter((row) => running.has(row.name));
  const title = [
    t('Schedules'),
    next && nextAt !== null ? `${nextRunPhrase(nextAt)} ${next.name}` : '',
    ...runs.map((row) => `${t('Island: Running')} ${row.name}`),
    failed ? t('{{name}} failed', { name: failed.name }) : '',
  ];
  return (
    <ElementSegment compact={compact} title={title.filter(Boolean).join(' · ')} icon={Clock} panel="schedule">
      <ScheduleValue compact={compact} nextAt={nextAt} failed={Boolean(failed)} running={runs.length > 0} />
    </ElementSegment>
  );
}

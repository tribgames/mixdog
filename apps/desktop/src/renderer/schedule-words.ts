import type { RecordValue } from './desktop-types';
import { t, uiFormatLocale } from './i18n';
import { frequencyFromCron } from './routine-sideview-model';
import { timeFormatOptions } from './time-format-preference';

export const weekdayOptions = () => [
  { value: '1', label: t('Monday') },
  { value: '2', label: t('Tuesday') },
  { value: '3', label: t('Wednesday') },
  { value: '4', label: t('Thursday') },
  { value: '5', label: t('Friday') },
  { value: '6', label: t('Saturday') },
  { value: '0', label: t('Sunday') },
];

export const weekdayLabel = (weekday: string) => weekdayOptions().find((option) => option.value === weekday)?.label;

/** An instant of a schedule, to the minute; '' when it is none. */
export function scheduleMoment(value: unknown): string {
  const at = new Date(String(value));
  if (Number.isNaN(at.getTime())) return '';
  return at.toLocaleString(uiFormatLocale(), {
    month: 'short',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
    ...timeFormatOptions(),
  });
}

/** "5 hours 5 minutes" of a fixed interval. */
function intervalLength(minutes: number): string {
  const parts = [
    ['hour', Math.floor(minutes / 60)],
    ['minute', minutes % 60],
  ] as const;
  return parts
    .filter(([, count]) => count > 0)
    .map(([unit, count]) =>
      new Intl.NumberFormat(uiFormatLocale(), { style: 'unit', unit, unitDisplay: 'long' }).format(count)
    )
    .join(' ');
}

/** When a schedule runs, in words ("Weekdays at 08:00"): a list row's line, an approval's time. */
export function describeSchedule(schedule: RecordValue): string {
  const every = Number(schedule.everyMinutes);
  if (every > 0) return t('Every {{duration}}', { duration: intervalLength(every) });
  if (schedule.whenAt) {
    const time = scheduleMoment(schedule.whenAt);
    return time ? t('Once at {{time}}', { time }) : t('One-shot');
  }
  const cron = String(schedule.whenCron || '');
  const parsed = frequencyFromCron(cron);
  if (!parsed.matched) return cron || String(schedule.time || '');
  if (parsed.kind === 'hourly') return t('Hourly at :{{minute}}', { minute: parsed.minute.padStart(2, '0') });
  if (parsed.kind === 'weekdays') return t('Weekdays at {{time}}', { time: parsed.clock });
  if (parsed.kind === 'weekly') {
    const day = weekdayLabel(parsed.weekday) || t('Weekly');
    return t('Every {{day}} at {{time}}', { day, time: parsed.clock });
  }
  return t('Daily at {{time}}', { time: parsed.clock });
}

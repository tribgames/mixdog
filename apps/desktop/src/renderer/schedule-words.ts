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

/** When a schedule runs, in words ("Weekdays at 08:00"): a list row's line, an approval's time. */
export function describeSchedule(schedule: RecordValue): string {
  if (schedule.whenAt) {
    const at = new Date(String(schedule.whenAt));
    return Number.isNaN(at.getTime())
      ? t('One-shot')
      : t('Once at {{time}}', {
          time: at.toLocaleString(uiFormatLocale(), {
            month: 'short',
            day: 'numeric',
            hour: '2-digit',
            minute: '2-digit',
            ...timeFormatOptions(),
          }),
        });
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

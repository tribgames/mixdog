import { useSyncExternalStore } from 'react';
import { t, uiFormatLocale } from './i18n';
import { timeFormatOptions } from './time-format-preference';

const DAY_MS = 86_400_000;

/** The day and clock of a pause divider in the UI locale and the local time zone: "Today", "Yesterday", the weekday
 *  within a week, else the date with its weekday (and its year when not this year's). */
export function timeGapLabel(at: number, now: number): { day: string; clock: string } {
  const locale = uiFormatLocale();
  const date = new Date(at);
  const today = new Date(now);
  const dayStart = (value: Date) => new Date(value.getFullYear(), value.getMonth(), value.getDate()).getTime();
  const daysAgo = Math.round((dayStart(today) - dayStart(date)) / DAY_MS);
  let day: string;
  if (daysAgo <= 0) day = t('Today');
  else if (daysAgo === 1) day = t('Yesterday');
  else if (daysAgo < 7) day = date.toLocaleDateString(locale, { weekday: 'long' });
  else
    day = date.toLocaleDateString(locale, {
      ...(date.getFullYear() === today.getFullYear() ? {} : { year: 'numeric' }),
      month: 'long',
      day: 'numeric',
      weekday: 'long',
    });
  return { day, clock: date.toLocaleTimeString(locale, { timeStyle: 'short', ...timeFormatOptions() }) };
}

const dayListeners = new Set<() => void>();
let midnight: ReturnType<typeof setTimeout> | undefined;

/** One timer for every shown divider, at the next local midnight, where "Today" and "Yesterday" move on. */
function scheduleMidnight(): void {
  const now = new Date();
  const next = new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1).getTime();
  midnight = setTimeout(() => {
    midnight = undefined;
    for (const listener of [...dayListeners]) listener();
    if (dayListeners.size > 0) scheduleMidnight();
  }, next - now.getTime());
}

function subscribeLocalDay(listener: () => void): () => void {
  dayListeners.add(listener);
  if (midnight === undefined) scheduleMidnight();
  return () => {
    dayListeners.delete(listener);
    if (dayListeners.size === 0 && midnight !== undefined) {
      clearTimeout(midnight);
      midnight = undefined;
    }
  };
}

const localDay = () => new Date().toDateString();

/** The centred time above a message the conversation paused before. */
export function TranscriptTimeGap({ at }: { at: number }) {
  useSyncExternalStore(subscribeLocalDay, localDay, localDay);
  const { day, clock } = timeGapLabel(at, Date.now());
  return (
    <div className="transcript-time-gap">
      <time dateTime={new Date(at).toISOString()}>
        <b>{day}</b> {clock}
      </time>
    </div>
  );
}

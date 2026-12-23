import { createContext, useSyncExternalStore } from 'react';
import { uiFormatLocale } from './i18n';
import { getTimeFormat, subscribeTimeFormat, timeFormatOptions } from './time-format-preference';

const formats = new Map<string, Intl.DateTimeFormat>();

/** Formats `at` as the local wall time. The cached formatters read UTC and are handed the instant shifted by the
 *  zone's offset at that instant, so a time zone changed while the app is open applies to every time shown next. */
function format(at: number, options: Intl.DateTimeFormatOptions): string {
  const locale = uiFormatLocale();
  const key = `${locale}|${options.dateStyle ?? ''}|${options.timeStyle ?? ''}|${options.hourCycle ?? ''}`;
  let formatter = formats.get(key);
  if (!formatter) {
    formatter = new Intl.DateTimeFormat(locale, { ...options, timeZone: 'UTC' });
    formats.set(key, formatter);
  }
  return formatter.format(at - new Date(at).getTimezoneOffset() * 60_000);
}

/** Draws the caller again when the clock style (Settings → Time format) changes. */
export function useClockStyle(): void {
  useSyncExternalStore(subscribeTimeFormat, getTimeFormat, getTimeFormat);
}

/** A message's time of day in the UI locale and the chosen clock style. */
export function messageClockText(at: number): string {
  return format(at, { timeStyle: 'short', ...timeFormatOptions() });
}

/** A day's full date in the UI locale: the transcript's date divider and the bot chat's day pill. */
export function messageDayText(at: number): string {
  return format(at, { dateStyle: 'full' });
}

const pad = (value: number) => String(value).padStart(2, '0');

/** Provided around a user bubble in a bot chat: the time that ends its foot line, waiting or sent (0: an earlier bubble
 *  of its run, which shows none). null outside a chat. */
export const ChatSentAtContext = createContext<number | null>(null);

/** When a message was sent or its turn ended, in the message's own meta line. */
export function MessageTime({ at, className }: { at: number; className: string }) {
  useClockStyle();
  return (
    <time
      className={className}
      dateTime={new Date(at).toISOString()}
      title={format(at, { dateStyle: 'full', timeStyle: 'short', ...timeFormatOptions() })}
    >
      {messageClockText(at)}
    </time>
  );
}

/** The date above the first message of a local day. */
export function TranscriptDayDivider({ at }: { at: number }) {
  const date = new Date(at);
  return (
    <div className="transcript-day-divider">
      <time dateTime={`${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`}>
        {messageDayText(at)}
      </time>
    </div>
  );
}

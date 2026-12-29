// How the statistics write their figures: by the app's own formats, in its language.
import type { DayRange } from '../DateRangePicker';
import { t, uiFormatLocale } from '../i18n';
import { formatTurnDuration } from '../text-format';
import { uiCurrency, uiNumber, uiTimeUnit } from '../ui-format';
import { usageCompact } from '../usage-format';
import { dayStart, type StatsFigures } from './stats-figures';

/** A period up to today, as the app's usage page calls it. */
export const periodName = (days: number) => (days === 30 ? t('Last 30 days') : t('Last 7 days'));
/** Days somebody chose; the year where it is another than now. */
export function rangeName({ startDay, endDay }: DayRange): string {
  const isPast = new Date(dayStart(endDay)).getUTCFullYear() !== new Date().getUTCFullYear();
  return new Intl.DateTimeFormat(uiFormatLocale(), {
    ...(isPast && { year: 'numeric' }),
    ...{ month: 'short', day: 'numeric', timeZone: 'UTC' },
  }).formatRange(dayStart(startDay), dayStart(endDay));
}
/** The days figures are of. */
export const spanName = ({ period, from, to }: StatsFigures) =>
  from ? rangeName({ startDay: from, endDay: to }) : periodName(period);

const rounded = (value: number, digits: number) => Number(value.toFixed(digits));

/** A share of requests or subscriptions, which the server tells to the tenth. */
export const sharePercent = (value: number) =>
  value < 0.05 ? `<${uiNumber(0.1, 1)}%` : `${uiNumber(value, value >= 99.95 ? 0 : 1)}%`;

/** A name on one line: between Japanese or Chinese letters a space is only where a folded head breaks. */
export const onOneLine = (name: string) =>
  name.replace(/([\p{sc=Han}\p{sc=Hira}\p{sc=Kana}]) (?=[\p{sc=Han}\p{sc=Hira}\p{sc=Kana}])/gu, '$1');

/** Code that is kept: published as whole per cents. */
export const whole = (value: number) => `${uiNumber(rounded(value, 1))}%`;
/** People, as whole per cents, too: of an add-on somebody has, 0 is a rounded figure. */
export const people = (value: number) => (value < 0.5 ? `<${whole(1)}` : whole(value));

/** Of a weekly limit, what a task or a hundred kept lines take. */
export const limitPercent = (value: number) =>
  `${value < 1 ? uiNumber(Number(value.toPrecision(2))) : uiNumber(value, 1)}%`;

export const tokens = (value: number) => usageCompact(value);
export const perSecond = (value: number) => uiNumber(Math.round(value));
/** Where it takes two lines, a number stays with its unit. */
export const duration = (ms: number) =>
  (formatTurnDuration(ms) || uiTimeUnit(rounded(ms / 1000, 1), 'second')).replace(/(\d) /g, '$1\u00a0');
export const times = (factor: number) => t('{{factor}}×', { factor: uiNumber(rounded(factor, 1)) });
export const dollars = (usd: number) => uiCurrency(usd, Number.isInteger(usd) ? 0 : 2);

const signed = (value: number, digits: number) => `${value < 0 ? '−' : '+'}${uiNumber(Math.abs(value), digits)}`;
/** The difference of two per cents; nothing where there is none. */
export function points(by: number): string {
  const far = rounded(by, 1);
  return far ? t('{{points}} pts', { points: signed(far, Number.isInteger(far) ? 0 : 1) }) : '';
}
/** How much more or less, in per cent of what it was; nothing where that says none, or it was nothing. */
export function byPercent(now: number, was: number): string {
  const by = was ? Math.round((now / was - 1) * 100) : 0;
  return by ? `${signed(by, 0)}%` : '';
}

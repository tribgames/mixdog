// How the statistics write their figures: by the app's own formats, in its language.
import { t } from '../i18n';
import { formatTurnDuration } from '../text-format';
import { uiCurrency, uiNumber, uiTimeUnit } from '../ui-format';
import { usageCompact } from '../usage-format';

const rounded = (value: number, digits: number) => Number(value.toFixed(digits));

/** A share, to the tenth; to the hundredth where that would be nothing. */
export function percent(value: number): string {
  const short = value === 0 || value >= 99.95;
  return `${uiNumber(value, short ? 0 : value < 0.095 ? 2 : 1)}%`;
}

/** A name on one line: between Japanese or Chinese letters a space is only where a folded head breaks. */
export const onOneLine = (name: string) =>
  name.replace(/([\p{sc=Han}\p{sc=Hira}\p{sc=Kana}]) (?=[\p{sc=Han}\p{sc=Hira}\p{sc=Kana}])/gu, '$1');

/** Published as whole per cents. */
export const whole = (value: number) => `${uiNumber(rounded(value, 1))}%`;

/** Of a weekly limit, what a task takes. */
export const perTask = (value: number) => `${value < 1 ? uiNumber(Number(value.toPrecision(2))) : uiNumber(value, 1)}%`;
/** Of a weekly limit, what a hundred kept lines take. */
export const perLines = (value: number) =>
  `${value < 1 ? uiNumber(value, 2) : uiNumber(Number(value.toPrecision(3)))}%`;

export const tokens = (value: number) => usageCompact(value);
export const perSecond = (value: number) => uiNumber(Math.round(value));
export const seconds = (ms: number) => t('{{seconds}}s', { seconds: uiNumber(ms / 1000, 1) });
export const duration = (ms: number) => formatTurnDuration(ms) || uiTimeUnit(rounded(ms / 1000, 1), 'second');
export const times = (factor: number) => t('{{factor}}×', { factor: uiNumber(rounded(factor, 1)) });
export const dollars = (usd: number) => uiCurrency(usd, Number.isInteger(usd) ? 0 : 2);

const signed = (value: number, said: string) => `${value < 0 ? '−' : '+'}${said}`;
/** The difference of two per cents. */
export const points = (by: number) => t('{{points}} pts', { points: signed(by, uiNumber(Math.abs(by), 1)) });
/** How much more or less, in per cent of what it was. */
export const byPercent = (by: number) => signed(by, `${uiNumber(Math.round(Math.abs(by)))}%`);

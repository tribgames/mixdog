// Usage statistics model: number/money formatting, plan labels, day/clock
// keys, trend grouping, period labels and the shared value cell.
import type { DesktopCapability } from '../shared/contract';
import { dayKey, pad2, type DayRange } from './DateRangePicker';
import { t, uiFormatLocale } from './i18n';
import { rows } from './record-utils';
import { timeFormatOptions } from './time-format-preference';
import { formatHitPercent, usageCompact, usageMoney, usageNumber } from './usage-format';

export type Row = Record<string, unknown>;
export type StatsRequest = (capability: DesktopCapability, args?: unknown[]) => Promise<unknown>;
export type SortKey = 'tokens' | 'costUsd' | 'turns';

export type Grain = 'hour' | 'day' | 'week' | 'month' | 'year';
export type StatsView = Grain | '7d' | 'custom';
export type Metric = 'tokens' | 'costUsd' | 'turns';
export type TrendGrouping = { grain: Grain; step: number; firstYear: number; lastYear: number };
const MAX_TREND_BARS = 30;

export function statsNumber(value: unknown): number {
  const amount = Number(value);
  return Number.isFinite(amount) ? amount : 0;
}

export function statsTokens(value: unknown, incomplete = false): string {
  if (incomplete && !(statsNumber(value) > 0)) return '—';
  return usageCompact(value) || '—';
}

/** A usage answer whose figures count only the calls that reported usage: a call reported none, or the
 *  answer does not say (unknown measurement coverage counts as unmeasured). */
export function usageFloor(row: Row): boolean {
  const unmeasured = usageNumber(row.unmeasuredTurns);
  return (unmeasured === null || unmeasured < 0 ? statsNumber(row.turns) : unmeasured) > 0;
}

/** The tooltip of a figure that counts only the requests whose usage was reported, marked `≥` as the lower bound it is. */
export function floorNote(): string {
  return t('Some usage was not reported by its provider or has no known price; figures marked ≥ are a lower bound.');
}

/** The tooltip of a lower bound shown without a mark (the composer island's and the session panel's figures). */
export function plainFloorNote(): string {
  return t('Some usage was not reported by its provider or has no known price; this figure is a lower bound.');
}

/** The tooltip of a cache hit rate while part of the usage is unmeasured. */
export function hitRateNote(): string {
  return t('The rate covers only the calls whose usage was reported.');
}

/** The tooltip of a conversation's hit rate where the tokens beside it, its compactions' among them, tell another. */
export function conversationHitNote(row: Row): string | undefined {
  const read = statsNumber(row.cacheRead);
  const prompt = statsNumber(row.input) + read + statsNumber(row.cacheWrite);
  if (usageNumber(row.cacheHitRate) === null || !(prompt > 0)) return undefined;
  return statsPercent(read / prompt) === statsPercent(row.cacheHitRate)
    ? undefined
    : t('The rate is that of the conversation itself: requests that summarize it are left out.');
}

export function statsCount(value: unknown): string {
  const count = usageNumber(value);
  if (count === null) return '—';
  // A request a window's edge cuts counts by its part there: whole ones are shown, and a part alone as one.
  const whole = count > 0 ? Math.max(1, Math.round(count)) : count;
  return whole.toLocaleString(uiFormatLocale());
}

/** Output tokens per second of request wall time, the bare figure (the unit
 *  rides the column header or label); `—` while no request was timed. */
export function statsSpeed(value: unknown): string {
  const speed = usageNumber(value);
  if (speed === null) return '—';
  return speed.toLocaleString(uiFormatLocale(), { maximumFractionDigits: speed < 10 ? 1 : 0 });
}

/** The note under a cache hit rate that leaves part of the row's requests out; none on a rate of all of them. */
export function partialHitNote(row: Row): string | undefined {
  return usageNumber(row.cacheHitRate) !== null && statsNumber(row.unmeasuredTurns) > 0 ? hitRateNote() : undefined;
}

export function statsPercent(value: unknown): string {
  const share = usageNumber(value);
  return share === null ? '—' : formatHitPercent(share);
}

export function unpricedTurns(row: Row): number {
  const turns = statsNumber(row.turns);
  const missing = usageNumber(row.costUnpricedTurns);
  if (missing !== null) return Math.max(0, missing);
  const known = usageNumber(row.costKnownTurns);
  if (known !== null) return Math.max(0, turns - known);
  return turns * (1 - Math.min(1, Math.max(0, statsNumber(row.costCoverage))));
}

export function statsMoney(row: Row): string {
  const missing = unpricedTurns(row);
  if (missing > 0 && missing >= statsNumber(row.turns)) return '—';
  return usageMoney(row.costUsd);
}

// The recorded route kind decides; the id is only the fallback for rows
// written before the rollup carried one. Reading the id first labelled a
// quota-metered API lane as a subscription.
export function statsPlan(provider: string, kind: string): 'api' | 'subscription' | 'local' | '' {
  const id = provider.toLowerCase();
  if (kind === 'local' || id === 'mixdog-local') return 'local';
  if (kind === 'oauth' || kind === 'quota-api') return 'subscription';
  if (kind === 'api') return 'api';
  if (id.includes('oauth')) return 'subscription';
  return id ? 'api' : '';
}

export function statsPlanLabel(plan: ReturnType<typeof statsPlan>): string {
  if (plan === 'subscription') return t('OAuth');
  if (plan === 'local') return t('Local');
  return plan === 'api' ? 'API' : '';
}

export function StatsValue({ value, loading = false }: { value: string; loading?: boolean }) {
  return loading ? <span className="usage-skeleton stats-value-skeleton" aria-hidden="true" /> : value;
}

/** Input as sent: fresh input plus the prompt written to cache. */
export function promptTokens(row: Row): number {
  return statsNumber(row.input) + statsNumber(row.cacheWrite);
}

export function promptDetail(row: Row, incomplete: boolean): string {
  return `${t('Cache excluded')}: ${statsTokens(row.input, incomplete)} · ${t('Cache writes')}: ${statsTokens(row.cacheWrite, incomplete)}`;
}

export function localDayKey(time: number): string {
  return dayKey(new Date(time));
}

function localClockKey(time: number): string {
  const date = new Date(time);
  return `${pad2(date.getHours())}:${pad2(date.getMinutes())}`;
}

/** Step a custom range by its own length, the way the preset arrows page.
 *  A range without clock times keeps landing on whole days. */
export function shiftCustomRange(range: DayRange, direction: 1 | -1): DayRange {
  const from = new Date(`${range.startDay}T${range.startTime || '00:00'}:00`).getTime();
  const to = new Date(`${range.endDay}T${range.endTime || '23:59'}:59.999`).getTime();
  const span = to - from + 1;
  const nextFrom = from + direction * span;
  const nextTo = to + direction * span;
  return {
    startDay: localDayKey(nextFrom),
    endDay: localDayKey(nextTo),
    ...(range.startTime ? { startTime: localClockKey(nextFrom) } : {}),
    ...(range.endTime ? { endTime: localClockKey(nextTo) } : {}),
  };
}

/** Monday of the week a `YYYY-MM-DD` day belongs to. */
function weekBucketKey(day: string): string {
  const date = new Date(`${day}T00:00:00`);
  if (Number.isNaN(date.getTime())) return day;
  // getDay() counts Sunday as 0; the week is read as Monday-first.
  date.setDate(date.getDate() - ((date.getDay() + 6) % 7));
  return localDayKey(date.getTime());
}

/** Count calendar buckets, including partial edges and dates with no usage.
 *  UTC date ordinals avoid DST changing the number of selected calendar days. */
export function resolveUsageTrendGrouping(startDay: string, endDay: string): TrendGrouping {
  const ordinal = (day: string) => Date.parse(`${day}T00:00:00Z`) / 86400000;
  const firstYear = Number(startDay.slice(0, 4));
  const lastYear = Number(endDay.slice(0, 4));
  const counts: Array<[Grain, number]> = [
    ['day', ordinal(endDay) - ordinal(startDay) + 1],
    ['week', (ordinal(weekBucketKey(endDay)) - ordinal(weekBucketKey(startDay))) / 7 + 1],
    ['month', (lastYear - firstYear) * 12 + Number(endDay.slice(5, 7)) - Number(startDay.slice(5, 7)) + 1],
    ['year', lastYear - firstYear + 1],
  ];
  const grain = counts.find(([, count]) => count <= MAX_TREND_BARS)?.[0] || 'year';
  return {
    grain,
    step: grain === 'year' ? Math.ceil((lastYear - firstYear + 1) / MAX_TREND_BARS) : 1,
    firstYear,
    lastYear,
  };
}

type TrendTotals = {
  tokens: number;
  costUsd: number;
  turns: number;
  unmeasuredTurns: number;
  costUnpricedTurns: number;
};

export type TrendBucket = TrendTotals & {
  key: string;
  label: string;
  future: boolean;
  fromMs: number | null;
  toMs: number | null;
  startDay: string;
  endDay: string;
  providers: Map<string, TrendTotals>;
};

function emptyTrendTotals(): TrendTotals {
  return { tokens: 0, costUsd: 0, turns: 0, unmeasuredTurns: 0, costUnpricedTurns: 0 };
}

function addTrendTotals(target: TrendTotals, row: Row) {
  target.tokens += statsNumber(row.tokens);
  target.costUsd += statsNumber(row.costUsd);
  target.turns += statsNumber(row.turns);
  target.unmeasuredTurns += statsNumber(row.unmeasuredTurns);
  target.costUnpricedTurns += unpricedTurns(row);
}

function trendBucketIdentity(
  entry: Row,
  index: number,
  day: string,
  { grain, step, firstYear, lastYear }: TrendGrouping
): { key: string; label: string } {
  let key = day;
  if (grain === 'hour') key = String(index).padStart(3, '0');
  else if (grain === 'year') key = day.slice(0, 4);
  else if (grain === 'month') key = day.slice(0, 7);
  else if (grain === 'week') key = weekBucketKey(day);
  if (grain === 'year' && step > 1) {
    key = String(firstYear + Math.floor((Number(key) - firstYear) / step) * step);
  }
  const finalYear = Math.min(Number(key) + step - 1, lastYear);
  const calendarLabel = grain === 'year' && step > 1 && finalYear > Number(key) ? `${key}–${finalYear}` : key;
  let label = calendarLabel;
  if (grain === 'hour') label = entry.unknown ? t('Unknown time') : String(entry.label || key);
  else if (grain === 'week') label = day;
  return { key, label };
}

export function groupTrend(daily: Row[], grouping: TrendGrouping): TrendBucket[] {
  const { grain } = grouping;
  const buckets = new Map<string, TrendBucket>();
  for (const [index, entry] of daily.entries()) {
    const day = String(grain === 'hour' ? entry.key || '' : entry.day || '');
    if (!day) continue;
    const { key, label: bucketLabel } = trendBucketIdentity(entry, index, day, grouping);
    const bucket = buckets.get(key) || {
      key,
      label: bucketLabel,
      ...emptyTrendTotals(),
      future: true,
      fromMs: usageNumber(entry.fromMs),
      toMs: usageNumber(entry.toMs),
      startDay: grain === 'hour' ? '' : day,
      endDay: grain === 'hour' ? '' : day,
      providers: new Map<string, TrendTotals>(),
    };
    bucket.future = bucket.future && entry.future === true;
    if (grain !== 'hour') bucket.endDay = day;
    addTrendTotals(bucket, entry);
    for (const slice of rows(entry.providers)) {
      const id = String(slice.provider || '');
      if (!id) continue;
      const provider = bucket.providers.get(id) || emptyTrendTotals();
      addTrendTotals(provider, slice);
      bucket.providers.set(id, provider);
    }
    buckets.set(key, bucket);
  }
  return [...buckets.values()].sort((a, b) => compareBucketKeys(a.key, b.key));
}

function compareBucketKeys(a: string, b: string): number {
  if (a < b) return -1;
  return a > b ? 1 : 0;
}

export function metricValue(bucket: TrendTotals, metric: Metric): number {
  if (metric === 'costUsd') return bucket.costUsd;
  return metric === 'turns' ? bucket.turns : bucket.tokens;
}

export function trendMetricTitle(metric: Metric, bucket: { costUnpricedTurns: number }): string | undefined {
  if (metric === 'tokens') return t('Cache excluded');
  if (metric === 'costUsd' && bucket.costUnpricedTurns > 0) return t('Partial API value');
  return undefined;
}

export function trendEmptyText(metric: Metric, series: TrendBucket[]): string {
  if (metric === 'costUsd' && series.some((entry) => entry.costUnpricedTurns > 0)) return t('Price unavailable');
  if (metric === 'costUsd' && series.some((entry) => entry.turns > 0)) return `${t('API value')} ${usageMoney(0)}`;
  if (series.some((entry) => entry.unmeasuredTurns > 0)) return t('Unknown usage');
  return t('No usage in this period.');
}

export function metricText(value: number, metric: Metric, incomplete = false): string {
  if (metric === 'turns') return statsCount(value);
  if (incomplete && value === 0) return '—';
  return metric === 'costUsd' ? usageMoney(value) : statsTokens(value, incomplete);
}

export function trendMetricText(totals: TrendTotals, metric: Metric): string {
  if (metric === 'costUsd') return statsMoney({ ...totals });
  return metricText(metricValue(totals, metric), metric, totals.unmeasuredTurns > 0);
}

export function trendPeriodLabel(
  bucket: Pick<TrendBucket, 'fromMs' | 'toMs' | 'startDay' | 'endDay' | 'label'>
): string {
  if (bucket.fromMs !== null && bucket.toMs !== null) {
    return new Intl.DateTimeFormat(uiFormatLocale(), {
      month: 'short',
      day: 'numeric',
      hour: '2-digit',
      minute: '2-digit',
      ...timeFormatOptions(),
    }).formatRange(new Date(bucket.fromMs), new Date(bucket.toMs));
  }
  if (!bucket.startDay) return bucket.label;
  return new Intl.DateTimeFormat(uiFormatLocale(), {
    year: 'numeric',
    month: 'short',
    day: 'numeric',
  }).formatRange(new Date(`${bucket.startDay}T00:00:00`), new Date(`${bucket.endDay}T00:00:00`));
}

/** A span between two instants with its dates in numbers and no leading zero on the hour, so a narrow place holds both ends. */
export function compactRangeLabel(fromMs: number, toMs: number, withYear = false): string {
  const format = new Intl.DateTimeFormat(uiFormatLocale(), {
    ...(withYear ? { year: 'numeric' as const } : {}),
    month: 'numeric',
    day: 'numeric',
    hour: 'numeric',
    minute: '2-digit',
    ...timeFormatOptions(),
  });
  const from = new Date(fromMs);
  const to = new Date(toMs);
  if (withYear || from.getFullYear() === to.getFullYear()) return format.formatRange(from, to);
  // A span across New Year makes formatRange spell both years; a window lasts
  // days, so its dates alone are unambiguous.
  const separator = format.formatRangeToParts(from, to).find((part) => part.source === 'shared')?.value;
  return `${format.format(from)}${separator}${format.format(to)}`;
}

/** The served period; without known bounds the last 24 hours and all history read as their name, any other view as empty.
 *  `compact` spells a clocked span's dates in numbers. */
export function periodLabel(view: StatsView | 'window', period: Row, firstDay?: string, compact = false): string {
  // A range cut by the clock reads like the rolling window: only the exact
  // instants tell the reader where a partial day was cut. So does one limit
  // window of a subscription, from its opening to its reset.
  const clocked = view === 'custom' && Boolean(period.startTime || period.endTime);
  if (view === 'hour' || view === 'window' || clocked) {
    if (!period.fromMs || !period.toMs) return view === 'hour' ? t('Last 24 hours') : '';
    const from = new Date(Number(period.fromMs));
    const to = new Date(Number(period.toMs));
    if (compact) {
      const past = clocked && from.getFullYear() !== new Date().getFullYear();
      return compactRangeLabel(from.getTime(), to.getTime(), past);
    }
    const options: Intl.DateTimeFormatOptions = {
      month: 'short',
      day: 'numeric',
      hour: '2-digit',
      minute: '2-digit',
      ...timeFormatOptions(),
    };
    if (clocked) options.year = 'numeric';
    return new Intl.DateTimeFormat(uiFormatLocale(), options).formatRange(from, to);
  }
  const startDay = view === 'year' ? firstDay : period.startDay;
  if (!startDay || !period.endDay) return view === 'year' ? t('All') : '';
  return new Intl.DateTimeFormat(uiFormatLocale(), {
    year: 'numeric',
    month: 'short',
    day: 'numeric',
  }).formatRange(new Date(`${String(startDay)}T00:00:00`), new Date(`${String(period.endDay)}T00:00:00`));
}

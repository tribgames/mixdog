// The published figures (`stats/getSharedStats`, the shapes of the server's `sample/`) as the pages show them.
import type { RecordValue } from '../desktop-types';
import { modelDisplayName, providerDisplayName } from '../provider-display';
import { record, rows } from '../record-utils';
import { subscriptionLabel } from '../subscription-providers';
import { usageProviderLabel } from '../usage-format';

export const STATS_PERIODS = [1, 7, 30] as const;
export type StatsPeriod = (typeof STATS_PERIODS)[number];
/** What published figures are asked for by: the days they cover up to today, or the one day before it they are about. */
export type StatsSpan = StatsPeriod | string;

/** Places or points won since the period before; null: it was not there then; undefined: there was no such period. */
export type Move = number | null | undefined;

interface ModelRow {
  model: string;
  maker: string;
  effort?: string;
}
export interface ShareRow extends ModelRow {
  share: number;
  rank: number;
  move?: Move;
  course?: Array<number | null>;
}
interface SpeedFigures {
  /** Of the lines written, those still in git 24 hours after each was, %. */
  kept?: number;
  taskTokens?: number;
  /** Of the weekly limit of a $20 subscription, %. */
  taskLimit?: number;
  taskMs?: number;
  tokS?: number;
}
export interface SpeedRow extends ModelRow, SpeedFigures {
  /** The same of each effort by itself, the lowest first. */
  efforts: Array<SpeedFigures & { effort: string }>;
}
/** A language, and how much of the code written in it is kept, best model first. */
interface LanguageRows {
  lang: string;
  rows: Array<{ model: string; maker: string; kept: number }>;
}
/** The medians of all agents' tasks with a model, day by day; `kept` is about the lines whose 24 hours ended that day. */
interface TrendCourses {
  kept?: Array<number | null>;
  taskMs?: Array<number | null>;
  tokS?: Array<number | null>;
}
interface TrendRow extends ModelRow, TrendCourses {
  /** The same of each effort by itself, the lowest first. */
  efforts: Array<TrendCourses & { effort: string }>;
}
/** An effort of a model: the code kept with it, and what a hundred lines that were kept took. */
export interface EffortRow {
  effort: string;
  kept: number;
  limit?: number;
  ms?: number;
  tokens?: number;
}
export interface SweetRow extends ModelRow {
  /** The effort that is worth it; null: they are too much alike; undefined: the limit is not known. */
  sweet?: string | null;
  efforts: EffortRow[];
}
interface AddonRow {
  id: string;
  on: number;
  used: number;
  rank: number;
  move?: Move;
}
interface MixRow {
  /** Empty: five subscriptions and more. */
  members: string[];
  share: number;
  rank: number;
  move?: Move;
}
interface PlanShareRow {
  provider: string;
  share: number;
  tiers: Array<{ tier: string; share: number }>;
}
interface ValueRow {
  provider: string;
  tier: string;
  usd: number;
  factor: number;
  course?: Array<number | null>;
}

export interface StatsFigures {
  /** The last day they cover, `YYYY-MM-DD`. */
  to: string;
  /** The days that have figures of their own, the newest first; only those of today name them. */
  days: string[];
  /** By built-in agent, and `all` of them together. */
  share: ReadonlyMap<string, ShareRow[]>;
  speed: ReadonlyMap<string, SpeedRow[]>;
  languages: LanguageRows[];
  trend: TrendRow[];
  sweet: SweetRow[];
  plans: PlanShareRow[];
  mix: MixRow[];
  extensions: AddonRow[];
  connectors: AddonRow[];
  value: ValueRow[];
  /** The model whose share rose the most in a week, and by how many points; null: none did. */
  rising?: { model: string; gain: number } | null;
}

// ── the door: what comes in fits, or is left out ──

const within =
  (low: number, high: number) =>
  (value: unknown): number | undefined =>
    typeof value === 'number' && value >= low && value <= high ? value : undefined;
/** Nothing, or up to `most`; not so little that another figure over it is without end. */
const upTo = (most: number) => {
  const some = within(1e-9, most);
  return (value: unknown) => (value === 0 ? 0 : some(value));
};
const portion = upTo(100);
/** What each can be at the most: what the server takes in a report, and what it reckons from that. */
const amounts = {
  taskTokens: upTo(50_000_000),
  taskMs: upTo(86_400_000),
  tokS: upTo(20_000),
  // $2,000, where one per cent of the week is worth a tenth of a cent.
  limit: upTo(2_000_000),
  // What a day's tasks at once can take.
  keptMs: upTo(8_640_000_000),
  keptTokens: upTo(50_000_000_000),
  usd: upTo(10_000),
  // One per cent of the week worth $1,000, for a plan of $1 a month.
  factor: upTo(435_000),
};
const MOST_ROWS = 100;
/** Five subscriptions and more are told as one, without their names. */
const MOST_MEMBERS = 4;
/** Places, of a hundred, and points. */
const change = within(-100, 100);
const placeOf = (value: unknown) => (Number.isInteger(value) ? within(1, MOST_ROWS)(value) : undefined);
const moveOf = (value: unknown): Move => (value === null ? null : change(value));
/** An id of the server's; pages find their parts by it. */
const idOf = (value: unknown) => (typeof value === 'string' && /^[a-z0-9][\w.-]*$/i.test(value) ? value : undefined);
/** A figure for each day of the period, null for one that has none; a single day has no course. */
const courseOf = (value: unknown, days: StatsPeriod, read: (one: unknown) => number | undefined) =>
  Array.isArray(value) && days > 1
    ? Array.from({ length: days }, (_, at) => read(value.at(at - days)) ?? null)
    : undefined;

/** The rows that fit of a list, given as such or under `rows`, a hundred at the most; each stands in it once. */
function listOf<T>(value: unknown, read: (row: RecordValue) => T | null, keyOf: (row: T) => string): T[] {
  const found = new Map<string, T>();
  for (const one of rows(Array.isArray(value) ? value : record(value).rows)) {
    if (found.size === MOST_ROWS) break;
    const row = read(one);
    if (row && !found.has(keyOf(row))) found.set(keyOf(row), row);
  }
  return [...found.values()];
}
const modelsOf = <T extends ModelRow>(value: unknown, read: (row: RecordValue, own: ModelRow) => T | null) =>
  listOf(
    value,
    (row) => {
      const { model } = row;
      if (typeof model !== 'string' || !model.trim()) return null;
      return read(row, { model, maker: idOf(row.maker) ?? '', effort: idOf(row.effort) });
    },
    ({ model }) => model
  );
const byAgent = <T>(value: unknown, read: (list: unknown) => T[]): ReadonlyMap<string, T[]> =>
  new Map(
    Object.entries(record(value))
      .slice(0, MOST_ROWS)
      .map(([agent, list]) => [agent, read(list)])
  );

function rankedOf<T>(row: RecordValue, own: T): (T & { share: number; rank: number; move: Move }) | null {
  const share = portion(row.share);
  const rank = placeOf(row.rank);
  return share === undefined || rank === undefined ? null : { ...own, share, rank, move: moveOf(row.move) };
}

const sharesIn = (days: StatsPeriod) => (list: unknown) =>
  modelsOf<ShareRow>(list, (row, own) => rankedOf(row, { ...own, course: courseOf(row.course, days, portion) }));

/** What is told of each effort of a model by itself. */
const effortsIn = <T>(value: unknown, read: (row: RecordValue) => T): Array<T & { effort: string }> =>
  listOf(
    value,
    (row) => {
      const effort = idOf(row.effort);
      return effort ? { effort, ...read(row) } : null;
    },
    ({ effort }) => effort
  );
const speedIn = (row: RecordValue): SpeedFigures => ({
  kept: portion(row.kept),
  taskTokens: amounts.taskTokens(row.taskTokens),
  taskLimit: amounts.limit(row.taskLimit),
  taskMs: amounts.taskMs(row.taskMs),
  tokS: amounts.tokS(row.tokS),
});
const speedsIn = (list: unknown) =>
  modelsOf<SpeedRow>(list, (row, own) => ({ ...own, ...speedIn(row), efforts: effortsIn(row.efforts, speedIn) }));
const coursesIn =
  (days: StatsPeriod) =>
  (row: RecordValue): TrendCourses => ({
    kept: courseOf(row.kept, days, portion),
    taskMs: courseOf(row.taskMs, days, amounts.taskMs),
    tokS: courseOf(row.tokS, days, amounts.tokS),
  });

function languageIn(row: RecordValue): LanguageRows | null {
  const lang = idOf(row.lang);
  const known = modelsOf(row.rows, (one, own) => {
    const kept = portion(one.kept);
    return kept === undefined ? null : { ...own, kept };
  });
  return lang && known.length ? { lang, rows: known } : null;
}

function effortIn(row: RecordValue): EffortRow | null {
  const effort = idOf(row.effort);
  const kept = portion(row.kept);
  if (!effort || kept === undefined) return null;
  const [limit, ms, tokens] = [amounts.limit(row.limit), amounts.keptMs(row.ms), amounts.keptTokens(row.tokens)];
  return { effort, kept, limit, ms, tokens };
}

function planIn(row: RecordValue): PlanShareRow | null {
  const provider = idOf(row.provider);
  const share = portion(row.share);
  if (!provider || share === undefined) return null;
  const tierIn = (one: RecordValue) => {
    const [tier, part] = [idOf(one.tier), portion(one.share)];
    return tier && part !== undefined ? { tier, share: part } : null;
  };
  return { provider, share, tiers: listOf(row.tiers, tierIn, ({ tier }) => tier) };
}

function mixIn(row: RecordValue): MixRow | null {
  if (!Array.isArray(row.members) || row.members.length > MOST_MEMBERS) return null;
  const members = row.members.flatMap((one) => idOf(one) ?? []);
  return members.length === row.members.length ? rankedOf(row, { members }) : null;
}

function addonIn(row: RecordValue): AddonRow | null {
  const id = idOf(row.id);
  const [on, used, rank] = [portion(row.on), portion(row.used), placeOf(row.rank)];
  if (!id || on === undefined || used === undefined || rank === undefined) return null;
  return { id, on, used, rank, move: moveOf(row.move) };
}

const valueIn =
  (days: StatsPeriod) =>
  (row: RecordValue): ValueRow | null => {
    const [provider, tier] = [idOf(row.provider), idOf(row.tier)];
    const [usd, factor] = [amounts.usd(row.usd), amounts.factor(row.factor)];
    if (!provider || !tier || usd === undefined || factor === undefined) return null;
    return { provider, tier, usd, factor, course: courseOf(row.course, days, amounts.factor) };
  };

function risingIn(value: unknown): StatsFigures['rising'] {
  if (value === null) return null;
  const { model, gain } = record(value);
  const risen = portion(gain);
  return typeof model === 'string' && model.trim() && risen ? { model, gain: risen } : undefined;
}

const DAY = 86_400_000;
const dayStart = (day: string) => Date.parse(`${day}T00:00:00Z`);
const isDay = (value: unknown): value is string =>
  typeof value === 'string' &&
  /^\d{4}-\d{2}-\d{2}$/.test(value) &&
  Number.isFinite(dayStart(value)) &&
  new Date(dayStart(value)).toISOString().startsWith(value);

const read = (figures: RecordValue, to: string, days: StatsPeriod): StatsFigures => ({
  to,
  days: Array.isArray(figures.days) ? figures.days.filter(isDay).slice(0, STATS_PERIODS.at(-1)) : [],
  share: byAgent(figures.share, sharesIn(days)),
  speed: byAgent(figures.speed, speedsIn),
  languages: listOf(figures.languages, languageIn, ({ lang }) => lang),
  trend: modelsOf<TrendRow>(figures.trend, (row, own) => ({
    ...own,
    ...coursesIn(days)(row),
    efforts: effortsIn(row.efforts, coursesIn(days)),
  })),
  sweet: modelsOf<SweetRow>(figures.sweet, (row, own) => ({
    ...own,
    sweet: row.sweet === null ? null : idOf(row.sweet),
    efforts: listOf(row.efforts, effortIn, ({ effort }) => effort),
  })),
  plans: listOf(figures.plans, planIn, ({ provider }) => provider),
  mix: listOf(figures.mix, mixIn, ({ members }) => members.join(' ')),
  extensions: listOf(figures.extensions, addonIn, ({ id }) => id),
  connectors: listOf(figures.connectors, addonIn, ({ id }) => id),
  value: listOf(figures.value, valueIn(days), ({ provider, tier }) => `${provider} ${tier}`),
  rising: risingIn(figures.rising),
});

/** null for what is no figures of a version and a period this app knows. Rows that do not fit are left out, lists end
 *  where the contract ends them and a measurement that can be none is not known, so the pages need not ask. */
export function readStatsFigures(value: unknown): StatsFigures | null {
  const figures = record(value);
  const { kind, v, to } = figures;
  const period = STATS_PERIODS.find((days) => days === figures.period);
  return kind === 'mixdog-stats' && v === 1 && isDay(to) && period ? read(figures, to, period) : null;
}

/** What there is before anything is published. */
export const NO_FIGURES = read({}, '', 1);

const sum = (values: readonly number[]) => values.reduce((all, value) => all + value, 0);

/** `values` in proportion as whole units that add up to `total`: the rest goes to the largest remainders. */
function wholeUnits(values: readonly number[], total: number): number[] {
  const all = sum(values);
  if (all <= 0) return values.map(() => 0);
  const exact = values.map((value) => (value / all) * total);
  const units = exact.map(Math.floor);
  exact
    .map((value, index) => ({ rest: value - (units[index] ?? 0), index }))
    .sort((a, b) => b.rest - a.rest)
    .slice(0, total - sum(units))
    .forEach(({ index }) => {
      units[index] = (units[index] ?? 0) + 1;
    });
  return units;
}

export type ModelFilter = (row: { model: string; maker: string }) => boolean;

/** The first `most` models by an agent's requests; their shares stay those of all its requests, as whole per cents that
 *  add up. */
export function picksOf(figures: StatsFigures, agent: string, filter?: ModelFilter, most = 3): ShareRow[] {
  const rows = figures.share.get(agent) ?? [];
  const shares = rows.map(({ share }) => share);
  const units = wholeUnits(shares, Math.round(sum(shares)));
  const all = rows.map((row, index) => ({ ...row, share: units[index] ?? 0 }));
  return (filter ? all.filter(filter) : all).slice(0, most);
}

/** The models by share. Under a filter the ones left are ranked, moved and shared out among themselves, on each day of their
 *  courses, too; one on which none of them was used has no figure. */
export function sharesOf(figures: StatsFigures, filter?: ModelFilter): ShareRow[] {
  const rows = figures.share.get('all') ?? [];
  if (!filter) return rows;
  const left = rows.filter(filter);
  const all = sum(left.map(({ share }) => share)) / 100 || 1;
  const before = left
    .filter(({ move }) => typeof move === 'number')
    .sort((a, b) => a.rank + (a.move ?? 0) - (b.rank + (b.move ?? 0)));
  const onDay = (at: number) => sum(left.map(({ course }) => course?.[at] ?? 0)) / 100;
  return left.map((row, index) => ({
    ...row,
    rank: index + 1,
    move: typeof row.move === 'number' ? before.indexOf(row) - index : row.move,
    share: row.share / all,
    course: row.course?.map((value, at) => (value === null ? null : onDay(at) ? value / onDay(at) : null)),
  }));
}

export type SpeedFact = 'kept' | 'taskTokens' | 'taskLimit' | 'taskMs' | 'tokS';

/** In the order of the columns. `low`: the less, the better. */
export const SPEED_FACTS: ReadonlyArray<{ key: SpeedFact; low?: boolean }> = [
  { key: 'kept' },
  { key: 'taskLimit', low: true },
  { key: 'taskMs', low: true },
  { key: 'taskTokens', low: true },
  { key: 'tokS' },
];

export interface SpeedSort {
  key: SpeedFact;
  turned: boolean;
}

/** The wanted column if it is shown, or the first: kept code, once a model has it. */
export function speedSort(wanted: SpeedSort | null, shown: readonly SpeedFact[]): SpeedSort {
  return wanted && shown.includes(wanted.key) ? wanted : { key: shown[0] ?? 'kept', turned: false };
}

/** Of two figures of a column the better one first. */
export const betterFirst = (key: SpeedFact) => {
  const way = SPEED_FACTS.find((fact) => fact.key === key)?.low ? 1 : -1;
  return (a: number, b: number) => (a - b) * way;
};

/** With the figures of the effort that is best in a column, and with its name; where no effort of its own has that figure,
 *  with those of all together. */
function atItsBest(row: SpeedRow, key: SpeedFact): SpeedRow {
  const better = betterFirst(key);
  let best: SpeedRow['efforts'][number] | undefined;
  for (const one of row.efforts) {
    const [value, most] = [one[key], best?.[key]];
    if (value !== undefined && (most === undefined || better(value, most) < 0)) best = one;
  }
  return { ...row, effort: undefined, ...best };
}

/** Each model at its best effort, the best first; one without the figure stands below, whichever way round. */
function inOrder(rows: readonly SpeedRow[], { key, turned }: SpeedSort): SpeedRow[] {
  const better = betterFirst(key);
  return rows
    .map((row) => atItsBest(row, key))
    .sort((a, b) => {
      const [one, other] = [a[key], b[key]];
      if (one === undefined || other === undefined) {
        if (one !== other) return one === undefined ? 1 : -1;
      } else if (one !== other) return turned ? better(other, one) : better(one, other);
      return a.model.localeCompare(b.model, 'en');
    });
}
export const speedsOf = (figures: StatsFigures, agent: string, sort: SpeedSort, filter?: ModelFilter): SpeedRow[] =>
  inOrder((figures.speed.get(agent) ?? []).filter(filter ?? (() => true)), sort);

/** The places of the models in a column, the best first whichever way it is turned; one without a figure in it has none. */
export const placesOf = (rows: readonly SpeedRow[], key: SpeedFact): ReadonlyMap<string, number> =>
  new Map(
    inOrder(rows, { key, turned: false })
      .filter((row) => row[key] !== undefined)
      .map(({ model }, index) => [model, index + 1])
  );

export type AddonKind = 'extensions' | 'connectors';

/** The model `agent` used the most first; one that is no longer among its models stands last. */
export function byUse(figures: StatsFigures, agent: string): (a: { model: string }, b: { model: string }) => number {
  const used = (figures.share.get(agent) ?? []).map(({ model }) => model);
  const place = ({ model }: { model: string }) => (used.includes(model) ? used.indexOf(model) : used.length);
  return (a, b) => place(a) - place(b);
}

const EFFORTS = ['none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max', 'ultra', 'persistent'];
/** These have their place whether a model has them or not. */
const USUAL_EFFORTS = new Set(['low', 'medium', 'high', 'xhigh', 'max']);

/** The efforts that stand beside each other, lowest first. */
export function effortsOf({ sweet }: StatsFigures): string[] {
  const found = new Set(sweet.flatMap(({ efforts }) => efforts.map(({ effort }) => effort)));
  return EFFORTS.filter((effort) => USUAL_EFFORTS.has(effort) || found.has(effort));
}

/** The models whose efforts can be compared: with two and more. */
export function sweetsOf(figures: StatsFigures, filter?: ModelFilter): SweetRow[] {
  return figures.sweet
    .map((row) => ({
      ...row,
      efforts: row.efforts
        .filter(({ effort }) => EFFORTS.includes(effort))
        .sort((a, b) => EFFORTS.indexOf(a.effort) - EFFORTS.indexOf(b.effort)),
    }))
    .filter((row) => row.efforts.length > 1 && (!filter || filter(row)))
    .sort(byUse(figures, 'lead'));
}

/** Whether a figure of the models' days is known at all: kept code comes a day after the first reports. */
const TREND_FACTS = ['kept', 'taskMs', 'tokS'] as const;
export type TrendFact = (typeof TREND_FACTS)[number];
export const hasDays = (course?: ReadonlyArray<number | null>) => course?.some((value) => value !== null) ?? false;
export const trendFacts = ({ trend }: StatsFigures) =>
  TREND_FACTS.filter((fact) => trend.some((row) => hasDays(row[fact])));

export interface PlanGroup {
  provider: string;
  /** Of all subscriptions, %, as the plans under it. */
  share: number;
  /** Largest first; none where the shares of its plans are not known. */
  plans: Array<{ tier: string; share: number }>;
}

/** The subscriptions, largest first; the plans of a provider, if any, add up to it, to the tenth. */
export function plansOf(figures: StatsFigures): PlanGroup[] {
  const tenths = wholeUnits(
    figures.plans.map(({ share }) => share),
    1000
  );
  return figures.plans
    .map(({ provider, tiers }, index) => {
      const own = tenths[index] ?? 0;
      const parts = wholeUnits(
        tiers.map(({ share }) => share),
        own
      );
      return {
        provider,
        share: own / 10,
        plans: tiers.map(({ tier }, at) => ({ tier, share: (parts[at] ?? 0) / 10 })).sort((a, b) => b.share - a.share),
      };
    })
    .sort((a, b) => b.share - a.share);
}

/** The published figure of a day, `ago` days before the last one; the oldest comes first. */
export interface CurveDay {
  ago: number;
  value: number;
}

export interface PlanValue {
  tier: string;
  usd: number;
  /** What the full limit is worth at API prices, in times the price: on the last day that has a figure. */
  factor: number;
  /** The level its days lie about where the period begins. */
  was: number;
  /** Where its limit changed: how many days before the last one of the figures the new factor was reached. */
  changes: Array<{ ago: number; factor: number }>;
  days: CurveDay[];
}
interface ProviderValue {
  provider: string;
  /** Best first. */
  plans: PlanValue[];
}

const middle = (values: readonly number[]) => [...values].sort((a, b) => a - b)[values.length >> 1] ?? 0;

/** Puts `value` in its place among the `sorted` ones; how much farther the whole then lies from its median. */
function putIn(sorted: number[], value: number): number {
  const half = sorted.length >> 1;
  const high = sorted[half] ?? value;
  const low = sorted.length % 2 ? high : (sorted[half - 1] ?? value);
  let at = sorted.length;
  while (at && (sorted[at - 1] ?? 0) > value) at--;
  sorted.splice(at, 0, value);
  return Math.max(0, low - value, value - high);
}

/** What a new level costs, in what its days are off by: two days a third off each. */
const LEVEL_PRICE = 0.6;
/** How far a day must have gone from one level to the next to have reached it. */
const REACHED = 0.75;

/** The fewest level stretches that explain the days, each at the median of its own. A day is off by a part of its figure:
 *  a new stretch must save more than it costs, and is no single day. A change can take more than one: the new level begins
 *  where it is reached. */
function levelsOf(days: readonly CurveDay[]): CurveDay[] {
  // Nothing is no part of anything.
  const known = days.filter(({ value }) => value > 0);
  const shortest = Math.min(2, known.length);
  const least = [0];
  const from = [0];
  for (let end = 1; end <= known.length; end++) {
    least[end] = Number.POSITIVE_INFINITY;
    // The stretch grows towards the first day, and with it what its days are off by.
    const stretch: number[] = [];
    let off = 0;
    for (let start = end - 1; start >= 0; start--) {
      off += putIn(stretch, Math.log(known[start]?.value ?? 1));
      if (end - start < shortest) continue;
      const cost = (least[start] ?? 0) + LEVEL_PRICE + off;
      if (cost <= (least[end] ?? 0)) {
        least[end] = cost;
        from[end] = start;
      }
    }
  }
  const stretches: CurveDay[][] = [];
  for (let end = known.length; end > 0; end = from[end] ?? 0) stretches.unshift(known.slice(from[end] ?? 0, end));
  const levels: CurveDay[] = [];
  for (const stretch of stretches) {
    const value = middle(stretch.map((day) => day.value));
    const was = levels.at(-1)?.value ?? 0;
    const reached = stretch.find((day) => (day.value - was) / (value - was) >= REACHED);
    if (reached) levels.push({ ago: reached.ago, value });
  }
  return levels;
}

/** The days that have a figure. */
export const daysOf = (course: ReadonlyArray<number | null> = []): CurveDay[] =>
  course.flatMap((value, at) => (value === null ? [] : [{ ago: course.length - 1 - at, value }]));

/** An effort of a model over the days; without a name it is all of them together. */
export interface EffortLine {
  effort?: string;
  /** The oldest first, one at the least. */
  days: CurveDay[];
}

/** A model's lines over the last `most` days: one for each effort, and that of all together where it has a later figure than
 *  each of them, as `atItsBest` has it for a day. The best where it ends comes first, and one that ended before the others
 *  after them. */
export function effortLines(row: TrendRow, fact: TrendFact, most: number): EffortLine[] {
  const known = (lines: readonly EffortLine[]) =>
    lines
      .map((line) => ({ ...line, days: line.days.filter(({ ago }) => ago <= most) }))
      .filter(({ days }) => days.length);
  const better = betterFirst(fact);
  const endOf = ({ days }: EffortLine) => days.at(-1)?.ago ?? 0;
  const efforts = known(row.efforts.map((one) => ({ effort: one.effort, days: daysOf(one[fact]) })));
  const together = known([{ days: daysOf(row[fact]) }]).filter((all) =>
    efforts.every((one) => endOf(all) < endOf(one))
  );
  const lines = [...together, ...efforts];
  const end = Math.min(...lines.map(endOf));
  return lines.sort(
    (a, b) =>
      Number(endOf(a) > end) - Number(endOf(b) > end) || better(a.days.at(-1)?.value ?? 0, b.days.at(-1)?.value ?? 0)
  );
}

/** The places of the models of `filter` by the figures of the last day that any model has one of, as model performance has
 *  them for that day. */
export function trendPlaces(
  { trend }: StatsFigures,
  fact: TrendFact,
  filter?: ModelFilter
): ReadonlyMap<string, number> {
  const end = Math.min(...trend.flatMap((row) => daysOf(row[fact]).at(-1)?.ago ?? []));
  const onIt = (one: TrendCourses) => ({ [fact]: figureOn(daysOf(one[fact]), end) });
  const rows = trend.filter(filter ?? (() => true)).map((row) => ({
    ...{ model: row.model, maker: row.maker, ...onIt(row) },
    efforts: row.efforts.map((one) => ({ effort: one.effort, ...onIt(one) })),
  }));
  return placesOf(rows, fact);
}

/** The published figure of a day, if it has one. */
export const figureOn = (days: readonly CurveDay[], ago: number) => days.find((day) => day.ago === ago)?.value;

/** Where a line is on a day, or between two; null before it begins and after it ends. */
export function valueOn(days: readonly CurveDay[], ago: number): number | null {
  const next = days.findIndex((day) => day.ago <= ago);
  const [before, after] = [days[next - 1], days[next]];
  if (after?.ago === ago) return after.value;
  if (!before || !after) return null;
  return after.value + ((before.value - after.value) * (ago - after.ago)) / (before.ago - after.ago);
}

/** The factor of a day by the limits of that day; its own figure lies beside it by what one day is off. */
const levelOn = ({ was, changes }: PlanValue, ago: number) =>
  changes.findLast((change) => change.ago >= ago)?.factor ?? was;

/** A plan as its line runs from `since` days before the last one. */
export const latelyOf = (plan: PlanValue, since: number): PlanValue => ({
  ...plan,
  was: levelOn(plan, since),
  changes: plan.changes.filter(({ ago }) => ago < since),
  days: plan.days.filter(({ ago }) => ago <= since),
});

function planValue({ tier, usd, factor, course }: ValueRow): PlanValue {
  const days = daysOf(course);
  const [first, ...changes] = levelsOf(days).map(({ ago, value }) => ({ ago, factor: value }));
  // The published factor is the period's median: with a figure for each day, that of the last one counts.
  return { tier, usd, factor: days.at(-1)?.value ?? factor, was: first?.factor ?? factor, changes, days };
}

/** The providers by their best plan, each with its plans by factor. */
export function valuesOf(figures: StatsFigures): ProviderValue[] {
  const found = new Map<string, PlanValue[]>();
  for (const row of figures.value) {
    const plans = found.get(row.provider);
    if (plans) plans.push(planValue(row));
    else found.set(row.provider, [planValue(row)]);
  }
  return [...found]
    .map(([provider, plans]) => ({
      provider,
      plans: plans.sort((a, b) => b.factor - a.factor || a.usd - b.usd),
    }))
    .sort((a, b) => (b.plans[0]?.factor ?? 0) - (a.plans[0]?.factor ?? 0));
}

/** How many days the last day of the figures lies back: they end today, or when they were kept. */
export const daysBehind = ({ to }: Pick<StatsFigures, 'to'>, now = Date.now()) =>
  Math.max(0, Math.floor((now - dayStart(to)) / DAY));

/** The date `ago` days before the last day of the figures. */
export const dayOf = ({ to }: Pick<StatsFigures, 'to'>, ago: number, locale: string) =>
  new Intl.DateTimeFormat(locale, { month: 'short', day: 'numeric', timeZone: 'UTC' }).format(dayStart(to) - ago * DAY);

// ── names ──

export interface StatsAgent {
  id: string;
  name: string;
}
/** They have a route of their own, but no row among the agents. */
const FIRST_AGENTS: readonly StatsAgent[] = [
  { id: 'lead', name: 'Lead' },
  { id: 'web-search', name: 'Web Search' },
];

/** They stand before the agents that work for another. */
const SERVICES = ['explore', 'maintainer'];

/** The agents the figures tell of, and the `chosen` one: built-in ones alone, which the app's own list does not tell from
 *  those a person made. Named and ordered as the app's Workflows page has them; until that is read, as the figures do. */
export function statsAgents(
  live: ReadonlyArray<{ id: string; label: string; contact: boolean }>,
  figures: StatsFigures | null | undefined,
  chosen: string
): StatsAgent[] {
  const told = new Set([...(figures?.share.keys() ?? []), ...(figures?.speed.keys() ?? []), chosen]);
  told.delete('all');
  const first = FIRST_AGENTS.filter(({ id }) => told.delete(id));
  const known = live.length
    ? live.filter(({ id, contact }) => !contact && told.has(id)).map(({ id, label }) => ({ id, name: label }))
    : [...told].map((id) => ({ id, name: titled(id) }));
  const services = SERVICES.flatMap((service) => known.find(({ id }) => id === service) ?? []);
  return [...first, ...services, ...known.filter((agent) => !services.includes(agent))];
}

/** The ink a provider or a maker has in every picture of the window, by the names stats.css has them under; what has none
 *  is grey. */
const INKS = new Map([
  ['anthropic', 'purple'],
  ['openai', 'teal'],
  ['google', 'mauve'],
  ['antigravity', 'mauve'],
  ['xai', 'gold'],
  ['meta', 'blue'],
]);
export const statsInk = (id: string) => `var(--stats-${INKS.get(id) ?? 'grey'})`;

const WORDS = new Map([
  ['ai', 'AI'],
  ['supergrok', 'SuperGrok'],
]);
/** "ai-ultra-5x" as "AI Ultra 5x". */
const titled = (id: string) =>
  id
    .split('-')
    .map((word) => WORDS.get(word) ?? word.charAt(0).toUpperCase() + word.slice(1))
    .join(' ');

/** The providers whose id in the figures is not the one they have here. */
const SIGNED_IN_AS = new Map([
  ['xai', 'grok'],
  ['meta', 'muse-code'],
]);
/** The provider of this app a subscription belongs to. */
function providerOf(id: string): string | null {
  const provider = `${SIGNED_IN_AS.get(id) ?? id}-oauth`;
  return subscriptionLabel(provider) ? provider : null;
}
/** Shorter than this app has them elsewhere: they stand over a column. */
const SHORT_NAMES = new Map([['meta', 'Muse']]);

/** A subscription: one name for a provider wherever it stands, and the id its mark is drawn from. */
export function subscriptionOf(id: string): { name: string; icon: string; ink: string } {
  const provider = providerOf(id);
  const name = SHORT_NAMES.get(id) ?? (provider ? usageProviderLabel(providerDisplayName(provider)) : titled(id));
  return { name, icon: provider ?? '', ink: statsInk(id) };
}
export const planName = titled;
/** What the plans of a provider are sold under, where that is not its name here. */
const PLAN_BRANDS = new Map([
  ['openai', 'ChatGPT'],
  ['meta', 'Muse'],
  ['antigravity', ''],
]);
/** A plan's full name on two lines: "Claude / Pro", "ChatGPT / Pro 200". Where it is sold under no brand, or its name says
 *  it, the last word has the second: "AI Ultra / 20x", "SuperGrok / Heavy". */
export function planLines(provider: string, tier: string): string[] {
  const brand = PLAN_BRANDS.get(provider) ?? subscriptionLabel(providerOf(provider) ?? '');
  const name = titled(tier);
  return brand && !name.includes(brand) ? [brand, name] : name.split(/ (?=\S+$)/);
}

/** The makers of models: the name in the list of choices, and the id its mark is drawn from. */
const MAKERS = new Map<string, { name: string; icon?: string }>([
  ...['anthropic', 'openai', 'xai', 'deepseek'].map(
    (id) => [id, { name: usageProviderLabel(providerDisplayName(id)), icon: id }] as const
  ),
  ['google', { name: 'Google', icon: 'google' }],
  ['moonshot', { name: 'Moonshot AI' }],
  ['zai', { name: 'Z.ai' }],
  ['alibaba', { name: 'Alibaba' }],
  ['minimax', { name: 'MiniMax' }],
  ['xiaomi', { name: 'Xiaomi', icon: 'mimo' }],
  ['mistral', { name: 'Mistral' }],
  ['meta', { name: 'Meta', icon: 'muse-code' }],
]);
export const makerMark = (maker: string) => MAKERS.get(maker)?.icon;
export const makerNames = () => [...MAKERS].map(([id, { name }]) => ({ id, name }));

const LANGUAGES = new Map([
  ['typescript', 'TypeScript'],
  ['javascript', 'JavaScript'],
  ['csharp', 'C#'],
  ['cpp', 'C++'],
  ['objc', 'Objective-C'],
  ['php', 'PHP'],
  ['powershell', 'PowerShell'],
  ['sql', 'SQL'],
  ['html', 'HTML'],
  ['css', 'CSS'],
]);
export const languageName = (id: string) => LANGUAGES.get(id) ?? titled(id);

/** The app's own name of a model; one it has no name for is read from its id. */
export function statsModelName(model: string): string {
  const name = modelDisplayName(model);
  return (name === model ? titled(model) : name)
    .replace(/(\d)-(?=[A-Z][a-z])/g, '$1 ')
    .replace(/([a-z])-(?=[A-Z]\d)/g, '$1 ');
}

// The published figures (`stats/getSharedStats`, the shapes of the server's `sample/`) as the pages show them.
import type { RecordValue } from '../desktop-types';
import { modelDisplayName, providerDisplayName } from '../provider-display';
import { record, rows } from '../record-utils';
import { subscriptionLabel } from '../subscription-providers';
import { usageProviderLabel } from '../usage-format';

/** The periods one can choose, in days up to today or yesterday, as their files end. */
export const STATS_PERIODS = [7, 30] as const;
export type StatsPeriod = (typeof STATS_PERIODS)[number];
/** What published figures are asked for by: a period, the open day with the one before it, or a day that is over
 *  (`YYYY-MM-DD`). */
export type StatsSpan = StatsPeriod | 1 | string;

/** Places won since the period before; null: it was not there then; undefined: there was no such period. */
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
/** In how many days up to its own, that one among them, three people had a figure; 0: in no month. The file of a day says so
 *  of those they did not have on the day itself. */
type Within<K extends string> = { within?: Partial<Record<K, number>> };

export interface SpeedFigures extends Within<SpeedFact> {
  /** Of the lines written, those still there 24 hours after each was, %. */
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
/** The medians of all agents' tasks with a model on each day; `kept` is about the lines whose 24 hours ended that day. */
export interface TrendCourses {
  kept?: Array<number | null>;
  taskMs?: Array<number | null>;
  tokS?: Array<number | null>;
}
interface TrendRow extends ModelRow, TrendCourses {
  /** The same of each effort by itself, the lowest first. */
  efforts: Array<TrendCourses & { effort: string }>;
}
/** An effort of a model: the code kept with it, and what a hundred lines that were kept took. */
export interface EffortRow extends Within<EffortFact> {
  effort: string;
  kept: number;
  limit?: number;
  ms?: number;
  tokens?: number;
}
export type EffortFact = 'kept' | 'limit' | 'ms' | 'tokens';
export interface SweetRow extends ModelRow {
  /** The effort the server recommends by its last 30 days, whatever days these are: `efforts` may lack it. */
  sweet?: string;
  efforts: EffortRow[];
}
export interface AddonRow {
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
  /** Parts of all subscriptions, as `share` is; `tier` is empty for those whose plan is not known. */
  tiers: Array<{ tier: string; share: number }>;
}
interface ValueRow {
  provider: string;
  tier: string;
  usd: number;
  /** What a month of its full limit is worth at API prices, in dollars, and in times the price. */
  worth: number;
  factor: number;
  course?: Array<number | null>;
}

export interface StatsFigures {
  /** How many days they are of, */
  period: number;
  /** and the last of them, `YYYY-MM-DD`. */
  to: string;
  /** The first of them, where somebody chose the days. */
  from?: string;
  /** The first day that has figures of its own, where the file says it. */
  firstDay?: string;
  /** By built-in agent, and `all` of them together. */
  share: ReadonlyMap<string, ShareRow[]>;
  speed: ReadonlyMap<string, SpeedRow[]>;
  trend: TrendRow[];
  sweet: SweetRow[];
  plans: PlanShareRow[];
  mix: MixRow[];
  extensions: AddonRow[];
  connectors: AddonRow[];
  /** Of a day: what three people and more told of and none had. An empty list alone may be one that nobody told of. */
  none: AddonKind[];
  value: ValueRow[];
  /** Of a day: what a percent of the weekly limit of a $20 plan was worth on it, in USD, by maker. */
  perPct: ReadonlyMap<string, number>;
  /** Of a day: what fewer than three people had in the week up to it, for the days that somebody chooses. */
  few: {
    speed: ReadonlyMap<string, SpeedRow[]>;
    sweet: Array<ModelRow & { efforts: Array<Partial<EffortRow> & { effort: string }> }>;
  };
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
  // One per cent of the week worth $1,000: in a month, and of a plan of $1.
  worth: upTo(435_000),
  factor: upTo(435_000),
  perPct: within(1e-9, 1000),
};
export const MOST_ROWS = 100;
/** Five subscriptions and more are told as one, without their names. */
const MOST_MEMBERS = 4;
const placeOf = (value: unknown) => (Number.isInteger(value) ? within(1, MOST_ROWS)(value) : undefined);
const places = within(-MOST_ROWS, MOST_ROWS);
const moveOf = (value: unknown): Move => (value === null ? null : places(value));
/** An id of the server's; pages find their parts by it. */
const idOf = (value: unknown) => (typeof value === 'string' && /^[a-z0-9][\w.-]*$/i.test(value) ? value : undefined);
/** A figure for each of the days, null for one that has none. */
const courseOf = (value: unknown, days: number, read: (one: unknown) => number | undefined) =>
  Array.isArray(value) ? Array.from({ length: days }, (_, at) => read(value.at(at - days)) ?? null) : undefined;

/** What is no number of days says that there were never so many people. */
function withinOf<K extends string>({ within: told }: RecordValue, keys: readonly K[]): Within<K> {
  const days = Object.entries(record(told)).filter(([key]) => keys.some((one) => one === key));
  const read = (value: unknown) => (Number.isInteger(value) ? within(0, MOST_ROWS)(value) : undefined) ?? 0;
  if (!days.length) return {};
  return { within: Object.fromEntries(days.map(([key, value]) => [key, read(value)])) as Partial<Record<K, number>> };
}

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

const perPctIn = (value: unknown): StatsFigures['perPct'] =>
  new Map(
    Object.entries(record(value))
      .slice(0, MOST_ROWS)
      .flatMap(([maker, one]) => {
        const worth = amounts.perPct(one);
        return worth === undefined ? [] : [[maker, worth] as const];
      })
  );

function rankedOf<T>(row: RecordValue, own: T): (T & { share: number; rank: number; move: Move }) | null {
  const share = portion(row.share);
  const rank = placeOf(row.rank);
  return share === undefined || rank === undefined ? null : { ...own, share, rank, move: moveOf(row.move) };
}

const sharesIn = (days: number) => (list: unknown) =>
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
  ...withinOf(
    row,
    SPEED_FACTS.map(({ key }) => key)
  ),
});
const speedsIn = (list: unknown) =>
  modelsOf<SpeedRow>(list, (row, own) => ({ ...own, ...speedIn(row), efforts: effortsIn(row.efforts, speedIn) }));
const coursesIn =
  (days: number) =>
  (row: RecordValue): TrendCourses => ({
    kept: courseOf(row.kept, days, portion),
    taskMs: courseOf(row.taskMs, days, amounts.taskMs),
    tokS: courseOf(row.tokS, days, amounts.tokS),
  });

const tookIn = (row: RecordValue) => ({
  kept: portion(row.kept),
  limit: amounts.limit(row.limit),
  ms: amounts.keptMs(row.ms),
  tokens: amounts.keptTokens(row.tokens),
  ...withinOf(row, ['kept', 'limit', 'ms', 'tokens']),
});
const keptEfforts = (value: unknown): EffortRow[] =>
  effortsIn(value, tookIn).flatMap(({ kept, ...row }) => (kept === undefined ? [] : [{ ...row, kept }]));

function planIn(row: RecordValue): PlanShareRow | null {
  const provider = idOf(row.provider);
  const share = portion(row.share);
  if (!provider || share === undefined) return null;
  const tierIn = (one: RecordValue) => {
    const [tier, own] = [idOf(one.tier), portion(one.share)];
    // A file made before `part` tells a plan as a part of its provider's known ones alone.
    return tier && own !== undefined ? { tier, share: portion(one.part) ?? (share * own) / 100 } : null;
  };
  const tiers = listOf(row.tiers, tierIn, ({ tier }) => tier);
  const unknown = portion(row.unknown);
  return { provider, share, tiers: unknown === undefined ? tiers : [...tiers, { tier: '', share: unknown }] };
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
  (days: number) =>
  (row: RecordValue): ValueRow | null => {
    const [provider, tier] = [idOf(row.provider), idOf(row.tier)];
    const [usd, worth, factor] = [amounts.usd(row.usd), amounts.worth(row.worth), amounts.factor(row.factor)];
    if (!provider || !tier || usd === undefined || worth === undefined || factor === undefined) return null;
    return { provider, tier, usd, worth, factor, course: courseOf(row.course, days, amounts.factor) };
  };

export const DAY = 86_400_000;
export const dayStart = (day: string) => Date.parse(`${day}T00:00:00Z`);
/** Whether a day without a file may still get one: yesterday's is made with its first report, which right after midnight
 *  (UTC) may not be in. */
export const mayStillCome = (day: string, now = Date.now()) => dayStart(day) >= now - (now % DAY) - DAY;
const isDay = (value: unknown): value is string =>
  typeof value === 'string' &&
  /^\d{4}-\d{2}-\d{2}$/.test(value) &&
  Number.isFinite(dayStart(value)) &&
  new Date(dayStart(value)).toISOString().startsWith(value);

/** An older server names no first day, but in the file of 1 day `days`, those that have figures, the newest first. */
const firstDayOf = ({ firstDay, days }: RecordValue, to: string) =>
  [firstDay, ...(Array.isArray(days) ? days.toReversed() : [])].filter(isDay).find((day) => day <= to);

const read = (figures: RecordValue, to: string, days: number): StatsFigures => ({
  period: days,
  to,
  firstDay: firstDayOf(figures, to),
  share: byAgent(figures.share, sharesIn(days)),
  speed: byAgent(figures.speed, speedsIn),
  trend: modelsOf<TrendRow>(figures.trend, (row, own) => ({
    ...own,
    ...coursesIn(days)(row),
    efforts: effortsIn(row.efforts, coursesIn(days)),
  })),
  sweet: modelsOf<SweetRow>(figures.sweet, (row, own) => ({
    ...own,
    sweet: idOf(row.sweet),
    efforts: keptEfforts(row.efforts),
  })),
  plans: listOf(figures.plans, planIn, ({ provider }) => provider),
  mix: listOf(figures.mix, mixIn, ({ members }) => members.join(' ')),
  extensions: listOf(figures.extensions, addonIn, ({ id }) => id),
  connectors: listOf(figures.connectors, addonIn, ({ id }) => id),
  none: ADDON_KINDS.filter((kind) => Array.isArray(figures.none) && figures.none.includes(kind)),
  value: listOf(figures.value, valueIn(days), ({ provider, tier }) => `${provider} ${tier}`),
  perPct: perPctIn(figures.perPct),
  few: fewIn(record(figures.few)),
});
const fewIn = ({ speed, sweet }: RecordValue): StatsFigures['few'] => ({
  speed: byAgent(speed, speedsIn),
  sweet: modelsOf(sweet, (row, own) => ({ ...own, efforts: effortsIn(row.efforts, tookIn) })),
});

/** null for what is no figures of a version this app knows, or not of the days they were asked for by. Rows that do not fit
 *  are left out, lists end where the contract ends them and a measurement that can be none is not known, so the pages need
 *  not ask. */
export function readStatsFigures(value: unknown, span: StatsSpan): StatsFigures | null {
  const figures = record(value);
  const { kind, v, to, period } = figures;
  const days = typeof span === 'number' ? span : 1;
  const isAsked = period === days && (typeof span === 'number' || to === span);
  return kind === 'mixdog-stats' && v === 1 && isDay(to) && isAsked ? read(figures, to, days) : null;
}

export const sum = (values: readonly number[]) => values.reduce((all, value) => all + value, 0);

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
const any: ModelFilter = () => true;

/** The models by an agent's requests, `all` of them together unless one is named. A filter leaves some of them out and ranks
 *  the others among themselves; their shares stay those of all requests, and how far they moved is the server's. */
export function sharesOf(figures: StatsFigures, filter?: ModelFilter, agent = 'all'): ShareRow[] {
  const rows = figures.share.get(agent) ?? [];
  return filter ? rows.filter(filter).map((row, index) => ({ ...row, rank: index + 1 })) : rows;
}

/** The models by all requests, with their shares on each day that has any, where one that was not used has 0. */
export function shareCurves(figures: StatsFigures): Array<ShareRow & { days: CurveDay[] }> {
  const rows = sharesOf(figures);
  const told = Array.from({ length: figures.period }, (_, at) => at).filter((at) =>
    rows.some(({ course }) => course?.[at] != null)
  );
  return rows.map((row) => ({
    ...row,
    days: told.map((at) => ({ ago: figures.period - 1 - at, value: row.course?.[at] ?? 0 })),
  }));
}

/** The model whose share rose the most from the first to the last day that has shares, in points; null: none did; undefined:
 *  no day has any. */
export function risingOf(figures: StatsFigures): { model: string; rise: number } | null | undefined {
  const rows = shareCurves(figures).flatMap(({ model, days }) => {
    const [first, last] = [days[0], days.at(-1)];
    return first && last ? [{ model, rise: Math.round((last.value - first.value) * 10) / 10 }] : [];
  });
  if (!rows.length) return undefined;
  const [most] = rows.sort((a, b) => b.rise - a.rise);
  return most && most.rise > 0 ? most : null;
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

/** As model performance opens. */
export const KEPT: SpeedSort = { key: 'kept', turned: false };

/** The wanted column if it is shown, or the first: kept code, once a model has it. */
export function speedSort(wanted: SpeedSort | null, shown: readonly SpeedFact[]): SpeedSort {
  return wanted && shown.includes(wanted.key) ? wanted : { key: shown[0] ?? 'kept', turned: false };
}

/** Of two figures of a column the better one first. */
const betterFirst = (key: SpeedFact) => {
  const way = SPEED_FACTS.find((fact) => fact.key === key)?.low ? 1 : -1;
  return (a: number, b: number) => (a - b) * way;
};

/** A model at one of its efforts; without one where none is told of it. */
export interface EffortSpeed extends ModelRow, SpeedFigures {
  rank?: number;
}

/** The models `agent` ran, each at each of its efforts, by a column: the best first and each with its place, whichever way
 *  it is turned; one without a figure in it has none and stands below. */
export function speedsOf(
  figures: StatsFigures,
  agent: string,
  { key, turned }: SpeedSort,
  filter = any
): EffortSpeed[] {
  const better = betterFirst(key);
  const rows = (figures.speed.get(agent) ?? [])
    .filter(filter)
    .sort((a, b) => a.model.localeCompare(b.model, 'en'))
    .flatMap(({ efforts, effort: _most, ...own }): EffortSpeed[] =>
      efforts.length ? efforts.map((one) => ({ model: own.model, maker: own.maker, ...one })) : [own]
    );
  const ranked = rows
    .flatMap((row) => {
      const value = row[key];
      return value === undefined ? [] : [{ row, value }];
    })
    .sort((a, b) => better(a.value, b.value))
    .map(({ row }, index) => ({ ...row, rank: index + 1 }));
  return [...(turned ? ranked.reverse() : ranked), ...rows.filter((row) => row[key] === undefined)];
}

const ADDON_KINDS = ['extensions', 'connectors'] as const;
export type AddonKind = (typeof ADDON_KINDS)[number];

/** The lowest first. */
export const EFFORTS = ['none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max', 'ultra', 'persistent'];
/** The efforts that stand beside each other, lowest first: those of any model, whichever models are chosen. */
export function effortsOf(figures: StatsFigures): string[] {
  const found = new Set(sweetsOf(figures).flatMap((row) => [row.sweet, ...row.efforts.map(({ effort }) => effort)]));
  return EFFORTS.filter((effort) => found.has(effort));
}

/** The models whose efforts can be compared: with two and more. In the order model performance opens in. */
export function sweetsOf(figures: StatsFigures, filter = any): SweetRow[] {
  const places = speedsOf(figures, 'all', KEPT).map(({ model }) => model);
  const placeOf = ({ model }: SweetRow) => (places.includes(model) ? places.indexOf(model) : places.length);
  return figures.sweet
    .map((row) => ({
      ...row,
      efforts: row.efforts
        .filter(({ effort }) => EFFORTS.includes(effort))
        .sort((a, b) => EFFORTS.indexOf(a.effort) - EFFORTS.indexOf(b.effort)),
    }))
    .filter((row) => row.efforts.length > 1 && filter(row))
    .sort((a, b) => placeOf(a) - placeOf(b));
}

/** The figures of model performance that are told by day, too. */
export const TREND_FACTS = ['kept', 'taskMs', 'tokS'] as const;
export type TrendFact = (typeof TREND_FACTS)[number];
/** Those any row of model performance has: kept code comes a day after the first reports. */
export const trendFacts = (figures: StatsFigures): TrendFact[] =>
  TREND_FACTS.filter((fact) => speedsOf(figures, 'all', KEPT).some((row) => row[fact] !== undefined));

export interface PlanGroup {
  provider: string;
  /** Of all subscriptions, %, as the plans under it. */
  share: number;
  /** Largest first, and last, without a `tier`, those whose plan is not known; none where a file tells of no plan. */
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
        plans: tiers
          .map(({ tier }, at) => ({ tier, share: (parts[at] ?? 0) / 10 }))
          .sort((a, b) => Number(!a.tier) - Number(!b.tier) || b.share - a.share),
      };
    })
    .sort((a, b) => b.share - a.share);
}

/** The figure of a day, `ago` days before the last one; the oldest comes first. */
export interface CurveDay {
  ago: number;
  value: number;
}

export interface PlanValue {
  tier: string;
  usd: number;
  /** What a month of its full limit is worth at API prices, in dollars, and in times the price. */
  worth: number;
  factor: number;
  course?: ReadonlyArray<number | null>;
}
interface PlanCurve {
  /** The level its days lie about where they begin. */
  was?: number;
  /** Where its limit changed: how many days before the last one the new factor was reached. */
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

/** The days of a course that have a figure. */
const daysOf = (course: ReadonlyArray<number | null> = []): CurveDay[] =>
  course.flatMap((value, at) => (value === null ? [] : [{ ago: course.length - 1 - at, value }]));

/** From the first two days in a row: one that lies by itself before them begins no curve. */
function curveOf(days: readonly CurveDay[]): CurveDay[] {
  const from = days.findIndex(({ ago }, at) => days[at + 1]?.ago === ago - 1);
  return from < 0 ? [] : days.slice(from);
}

/** A row of model performance, and the curve of its days. */
export interface EffortLine {
  effort?: string;
  value: number;
  rank: number;
  /** The oldest first; none where there are no two in a row. */
  days: CurveDay[];
}
/** A model with its rows, the best first, one at the least. */
interface ModelLines {
  model: string;
  maker: string;
  lines: EffortLine[];
}

/** The rows of model performance that have `fact`, put together by their models: these in the order of their best rows. */
export function modelLines(figures: StatsFigures, fact: TrendFact, filter?: ModelFilter): ModelLines[] {
  const found = new Map<string, ModelLines>();
  for (const row of speedsOf(figures, 'all', { key: fact, turned: false }, filter)) {
    const { model, maker, effort, rank, [fact]: value } = row;
    if (rank === undefined || value === undefined) continue;
    const told = figures.trend.find((one) => one.model === model);
    const courses = effort ? told?.efforts.find((one) => one.effort === effort) : told;
    const one = found.get(model) ?? { model, maker, lines: [] };
    one.lines.push({ effort, value, rank, days: curveOf(daysOf(courses?.[fact])) });
    found.set(model, one);
  }
  return [...found.values()];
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

/** The providers by their best plan, each with its plans by factor. */
export function valuesOf(figures: StatsFigures): ProviderValue[] {
  const found = new Map<string, PlanValue[]>();
  for (const { provider, ...plan } of figures.value) {
    const plans = found.get(provider);
    if (plans) plans.push(plan);
    else found.set(provider, [plan]);
  }
  return [...found]
    .map(([provider, plans]) => ({
      provider,
      plans: plans.sort((a, b) => b.factor - a.factor || a.usd - b.usd),
    }))
    .sort((a, b) => (b.plans[0]?.factor ?? 0) - (a.plans[0]?.factor ?? 0));
}

/** The factor of a plan on each day. */
export function planCurve({ course }: PlanValue): PlanCurve {
  const days = daysOf(course);
  const [first, ...changes] = levelsOf(days).map(({ ago, value }) => ({ ago, factor: value }));
  return { was: first?.factor, changes, days };
}

/** How many days the last day of the figures lies back: they end today or yesterday, or earlier when they were kept. */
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
/** Providers in the order they are named above, each once, and the others after them by their ids. */
export function inOrder(providers: readonly string[]): string[] {
  const known = [...INKS.keys()];
  const placeOf = (id: string) => (known.includes(id) ? known.indexOf(id) : known.length);
  return [...new Set(providers)].sort((a, b) => placeOf(a) - placeOf(b) || (a < b ? -1 : 1));
}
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
  ['stepfun', { name: 'StepFun' }],
]);
export const makerMark = (maker: string) => MAKERS.get(maker)?.icon;
export const makerNames = () => [...MAKERS].map(([id, { name }]) => ({ id, name }));

/** The app's own name of a model; one it has no name for is read from its id. */
export function statsModelName(model: string): string {
  const name = modelDisplayName(model);
  return (name === model ? titled(model) : name)
    .replace(/(\d)-(?=[A-Z][a-z])/g, '$1 ')
    .replace(/([a-z])-(?=[A-Z]\d)/g, '$1 ');
}

/** The family a name begins with, which the mark of its maker tells as well. */
const FAMILY = /^(?:Claude|GPT-[\d.]+|Gemini [\d.]+|DeepSeek V[\d.]+) /;
/** The names of models that stand together, each parted into its family and what is its own: where two would be called the
 *  same without it, the family is a part of that. */
export function partedNames(models: readonly string[]): Array<{ family: string; own: string }> {
  const names = models.map((model) => {
    const name = statsModelName(model);
    return { name, own: name.replace(FAMILY, '') };
  });
  return names.map(({ name, own }) =>
    names.filter((other) => other.own === own).length > 1
      ? { family: '', own: name }
      : { family: name.slice(0, name.length - own.length), own }
  );
}

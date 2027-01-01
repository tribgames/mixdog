// The days somebody chose: their figures put together from those of each day as the statistics server does it for 7 and 30
// days (its README), so the same days are told the same.
import type { DayRange } from '../DateRangePicker';
import {
  type AddonKind,
  type AddonRow,
  DAY,
  dayStart,
  type EffortFact,
  EFFORTS,
  MOST_ROWS,
  type ShareRow,
  SPEED_FACTS,
  type SpeedFigures,
  type StatsFigures,
  type StatsPeriod,
  sum,
  TREND_FACTS,
  type TrendCourses,
} from './stats-figures';
import type { SharedFigures } from './use-shared-figures';

/** As many days as can be chosen at once. */
export const MOST_DAYS = 90;
/** Whose file has the server's recommended efforts for any days: that of a day may keep an old choice. */
export const SWEET_PERIOD: StatsPeriod = 30;

/** The day `count` days after `day`. */
export const dayAfter = (day: string, count: number) =>
  new Date(dayStart(day) + count * DAY).toISOString().slice(0, 'YYYY-MM-DD'.length);
export const daysIn = ({ startDay, endDay }: DayRange) =>
  Array.from({ length: (dayStart(endDay) - dayStart(startDay)) / DAY + 1 }, (_, at) => dayAfter(startDay, at));

/** Sums of the same parts in another order differ in their last digits, which must decide no rank. */
const steady = (value: number) => Number(value.toPrecision(12));
const twoDigits = (value: number) => (value ? Number(value.toPrecision(2)) : 0);

function median(values: readonly number[]): number {
  const sorted = [...values].sort((a, b) => a - b);
  const half = sorted.length >> 1;
  const high = sorted[half] ?? 0;
  return sorted.length % 2 ? high : ((sorted[half - 1] ?? high) + high) / 2;
}

/** The figures of a row, and of some in how many days three people had them. */
type Told<K extends string> = Partial<Record<K, number>> & { within?: Partial<Record<K, number>> };

/** What a day's file has of one thing: its row, and the one of what falls short; each figure stands in one of the two. */
type OnDays<T> = ReadonlyArray<readonly T[]>;

/** A figure on each of the days, null where it has none; undefined where three people had it in no part of them. */
function toldOn<K extends string>(days: OnDays<Told<K>>, key: K): Array<number | null> | undefined {
  const rows = days.map((day) => day.find((row) => row[key] !== undefined));
  const isTold = rows.some((row, at) => {
    const within = row?.within?.[key] ?? 1;
    return row !== undefined && within > 0 && within <= at + 1;
  });
  return isTold ? rows.map((row) => row?.[key] ?? null) : undefined;
}

/** A limit of the day `at` of the range, as it is told over the range. */
type Level = (limit: number, at: number) => number;

/** A day's limits are percents of what a plan was worth then, so each is told at what a percent is worth now: the median of
 *  the last 7 days that say it. A day that does not keeps its own. */
function levelOf(days: ReadonlyArray<StatsFigures | null>, maker: string): Level {
  const worths = days.map((day) => day?.perPct.get(maker));
  const now = median(worths.filter((worth) => worth !== undefined).slice(-7));
  return (limit, at) => {
    const worth = worths[at];
    return worth === undefined ? limit : (limit * worth) / now;
  };
}

/** The median of each figure over the days that have it, rounded as the server shows it; null without any. */
function mediansOf<K extends string>(
  days: OnDays<Told<K>>,
  keys: readonly K[],
  level: Level
): Partial<Record<K, number>> | null {
  const known = keys.flatMap((key) => {
    const isLimit = key === 'limit' || key === 'taskLimit';
    const values = toldOn(days, key)?.flatMap((value, at) =>
      value === null ? [] : [isLimit ? level(value, at) : value]
    );
    return values ? [[key, (key === 'kept' ? Math.round : twoDigits)(median(values))] as const] : [];
  });
  return known.length ? (Object.fromEntries(known) as Partial<Record<K, number>>) : null;
}

/** Everything the days have rows for: the last one, and those of each day. */
function byKey<T>(days: OnDays<T>, keyOf: (row: T) => string) {
  const found = new Map<string, { key: string; last: T; rows: T[][] }>();
  for (const [at, rows] of days.entries()) {
    for (const row of rows) {
      const key = keyOf(row);
      const one = found.get(key) ?? { key, last: row, rows: days.map(() => []) };
      one.last = row;
      one.rows[at]?.push(row);
      found.set(key, one);
    }
  }
  return [...found.values()];
}
const modelOf = ({ model }: { model: string }) => model;

/** What `read` tells of each effort out of the rows of a model, the lowest first. */
const byEffort = <T extends { effort: string }, R>(
  models: OnDays<{ efforts: readonly T[] }>,
  read: (days: OnDays<T>) => R | null
) =>
  EFFORTS.flatMap((effort) => {
    const own = models.map((rows) => rows.flatMap(({ efforts }) => efforts.filter((one) => one.effort === effort)));
    const told = read(own);
    return told ? [{ effort, ...told }] : [];
  });

/** Shares as the mean of the days that have any, the largest first. A single day keeps its order, which the server made of
 *  more digits than it tells. */
function meansOf<T extends { share: number }>(days: OnDays<T>, keyOf: (row: T) => string) {
  const told = days.filter(({ length }) => length).length;
  const found = byKey(days, keyOf).map((one) => ({
    ...one,
    mean: steady(sum(one.rows.map(([row]) => row?.share ?? 0)) / told),
  }));
  if (told > 1) found.sort((a, b) => b.mean - a.mean || (a.key < b.key ? -1 : 1));
  return found.slice(0, MOST_ROWS).map((one, at) => ({ ...one, share: Math.round(one.mean * 10) / 10, rank: at + 1 }));
}

/** The mean shares of the models, 100 together over several days. The server's are of all requests of its days, which the files
 *  do not tell. */
function modelShares(days: OnDays<ShareRow>) {
  const found = meansOf(days, modelOf);
  if (days.filter(({ length }) => length).length < 2) return found;
  const all = sum(found.map(({ mean }) => mean)) || 1;
  return found.map((one) => ({ ...one, share: Math.round((one.mean / all) * 1000) / 10 }));
}

/** The one of most days; of several the latest. */
function mostOf(values: ReadonlyArray<string | undefined>): string | undefined {
  const known = values.flatMap((value) => value ?? []);
  const daysWith = (one: string) => known.filter((value) => value === one).length;
  return known.reduce<string | undefined>(
    (most, one) => (most && daysWith(most) > daysWith(one) ? most : one),
    undefined
  );
}

/** The mean of the days that tell of them, those on which nobody had any among them. */
function addonsOf(days: readonly StatsFigures[], kind: AddonKind): AddonRow[] {
  const told = days.filter((day) => day[kind].length || day.none.includes(kind)).map((day) => day[kind]);
  const found = byKey(told, ({ id }) => id).map(({ key: id, rows }) => {
    const mean = (what: 'on' | 'used') => steady(sum(rows.map(([row]) => row?.[what] ?? 0)) / told.length);
    return { id, on: mean('on'), used: mean('used') };
  });
  if (told.length > 1) found.sort((a, b) => b.used - a.used || b.on - a.on || (a.id < b.id ? -1 : 1));
  return found
    .slice(0, MOST_ROWS)
    .map(({ id, on, used }, at) => ({ id, on: Math.round(on), used: Math.round(used), rank: at + 1 }));
}

const speedOf = (days: OnDays<SpeedFigures>, level: Level) =>
  mediansOf(
    days,
    SPEED_FACTS.map(({ key }) => key),
    level
  );
function coursesOf(days: OnDays<SpeedFigures>): TrendCourses | null {
  const courses = TREND_FACTS.map((fact) => [fact, toldOn(days, fact)] as const);
  return courses.some(([, course]) => course) ? Object.fromEntries(courses) : null;
}
const takenOf = (days: OnDays<Told<EffortFact>>, level: Level) => {
  const { kept, ...taken } = mediansOf(days, ['kept', 'limit', 'ms', 'tokens'], level) ?? {};
  return kept === undefined ? null : { kept, ...taken };
};

/** `days`: the figures of each day of `range`, null for one without. What moved against days before is not known of them, nor
 *  which efforts are recommended (`advised`). */
export function rangeFigures(days: ReadonlyArray<StatsFigures | null>, range: DayRange): StatsFigures {
  const known = days.filter((day) => day !== null);
  const daysOf = <T>(read: (day: StatsFigures) => readonly T[] | undefined): OnDays<T> =>
    days.map((day) => (day && read(day)) ?? []);
  const agents = new Set(
    known.flatMap(({ share, speed, few }) => [share, speed, few.speed].flatMap((one) => [...one.keys()]))
  );
  const byAgent = <T>(read: (agent: string) => T[]) =>
    new Map([...agents].map((agent) => [agent, read(agent)] as const).filter(([, rows]) => rows.length));
  const speedsOn = (agent: string) =>
    byKey(
      daysOf(({ speed, few }) => [...(speed.get(agent) ?? []), ...(few.speed.get(agent) ?? [])]),
      modelOf
    );
  // Of all subscriptions of a day, not of those of the provider: how many it had goes from day to day.
  const plans = meansOf(
    daysOf((day) => day.plans.flatMap(({ provider, tiers }) => tiers.map((tier) => ({ provider, ...tier })))),
    ({ provider, tier }) => `${provider} ${tier}`
  );
  return {
    period: days.length,
    from: range.startDay,
    to: range.endDay,
    share: byAgent((agent) => {
      const tables = daysOf(({ share }) => share.get(agent));
      return modelShares(tables).map(({ last: { model, maker }, rows, share, rank }) => ({
        ...{ model, maker, effort: mostOf(rows.map(([row]) => row?.effort)), share, rank },
        // A model nobody used on a day others were used has a share of 0 there.
        course: tables.map(({ length }, at) => (length ? (rows[at]?.[0]?.share ?? 0) : null)),
      }));
    }),
    speed: byAgent((agent) =>
      speedsOn(agent).flatMap(({ last: { model, maker }, rows }) => {
        const level = levelOf(days, maker);
        const read = (own: OnDays<SpeedFigures>) => speedOf(own, level);
        const [own, efforts] = [read(rows), byEffort(rows, read)];
        return own || efforts.length ? [{ model, maker, ...own, efforts }] : [];
      })
    ),
    trend: speedsOn('all').flatMap(({ last: { model, maker }, rows }) => {
      const [own, efforts] = [coursesOf(rows), byEffort(rows, coursesOf)];
      return own || efforts.length ? [{ model, maker, ...own, efforts }] : [];
    }),
    sweet: byKey(
      daysOf(({ sweet, few }) => [...sweet, ...few.sweet]),
      modelOf
    ).flatMap(({ last: { model, maker }, rows }) => {
      const level = levelOf(days, maker);
      const efforts = byEffort(rows, (own: OnDays<Told<EffortFact>>) => takenOf(own, level));
      // One effort alone has nothing to be compared with.
      return efforts.length > 1 ? [{ model, maker, efforts }] : [];
    }),
    plans: meansOf(
      daysOf((day) => day.plans),
      ({ provider }) => provider
    ).map(({ key: provider, share }) => ({
      ...{ provider, share },
      tiers: plans
        .filter((plan) => plan.last.provider === provider)
        .map(({ last: { tier }, share }) => ({ tier, share })),
    })),
    mix: meansOf(
      daysOf((day) => day.mix),
      // Between equals the place is by the name the server has for five and more.
      ({ members }) => members.join(' ') || 'many'
    ).map(({ last: { members }, share, rank }) => ({ members, share, rank })),
    extensions: addonsOf(known, 'extensions'),
    connectors: addonsOf(known, 'connectors'),
    none: [],
    value: byKey(
      daysOf((day) => day.value),
      ({ provider, tier }) => `${provider} ${tier}`
    ).map(({ last: { provider, tier, usd }, rows }) => {
      const worth = median(rows.flatMap(([row]) => row?.worth ?? []));
      // Not the median of the days' factors, which are rounded.
      const factor = worth / usd;
      return {
        ...{ provider, tier, usd },
        worth: Math.round(worth),
        factor: factor < 10 ? Math.round(factor * 10) / 10 : Math.round(factor),
        course: rows.map(([row]) => row?.factor ?? null),
      };
    }),
    perPct: new Map(),
    few: { speed: new Map(), sweet: [] },
  };
}

/** The figures with the efforts that `advice` recommends. */
export function advised(figures: StatsFigures, advice: StatsFigures): StatsFigures {
  const recommended = new Map(advice.sweet.map(({ model, sweet }) => [model, sweet]));
  return { ...figures, sweet: figures.sweet.map((row) => ({ ...row, sweet: recommended.get(row.model) })) };
}

/** What the days of a range say together, once every one of them is answered, and the file of SWEET_PERIOD (`advice`): where
 *  that one cannot be had, no effort is recommended. */
export function rangeAnswer(
  days: ReadonlyArray<SharedFigures | undefined>,
  range: DayRange,
  advice: SharedFigures | undefined
): SharedFigures | undefined {
  if (days.includes(undefined)) return undefined;
  if (days.includes('offline')) return 'offline';
  const figures = days.map((day) => (typeof day === 'object' ? day : null));
  if (!figures.some((day) => day)) return 'few';
  if (advice === undefined) return undefined;
  const own = rangeFigures(figures, range);
  return typeof advice === 'object' ? advised(own, advice) : own;
}

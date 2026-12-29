// The days somebody chose: their figures put together from those of each day as the statistics server does it for 7 and 30
// days (its README), so the same days are told the same.
import type { DayRange } from '../DateRangePicker';
import {
  type AddonRow,
  DAY,
  dayStart,
  type EffortFact,
  type EffortRow,
  EFFORTS,
  SPEED_FACTS,
  type SpeedFigures,
  type StatsFigures,
  TREND_FACTS,
  type TrendCourses,
} from './stats-figures';
import type { SharedFigures } from './use-shared-figures';

/** As many days as can be chosen at once. */
export const MOST_DAYS = 90;
const MOST_ROWS = 100;

/** The day `count` days after `day`. */
export const dayAfter = (day: string, count: number) =>
  new Date(dayStart(day) + count * DAY).toISOString().slice(0, 'YYYY-MM-DD'.length);
export const daysIn = ({ startDay, endDay }: DayRange) =>
  Array.from({ length: (dayStart(endDay) - dayStart(startDay)) / DAY + 1 }, (_, at) => dayAfter(startDay, at));

const sum = (values: readonly number[]) => values.reduce((all, value) => all + value, 0);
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

/** The median of each figure over the days that have it, rounded as the server shows it; null without any. */
function mediansOf<K extends string>(days: OnDays<Told<K>>, keys: readonly K[]): Partial<Record<K, number>> | null {
  const known = keys.flatMap((key) => {
    const values = toldOn(days, key)?.filter((value) => value !== null);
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

/** Shares as the mean of the days that have any, 100 together, the largest first. */
function meansOf<T extends { share: number }>(days: OnDays<T>, keyOf: (row: T) => string) {
  const found = byKey(days, keyOf)
    .map((one) => ({ ...one, all: steady(sum(one.rows.map(([row]) => row?.share ?? 0))) }))
    .sort((a, b) => b.all - a.all || (a.key < b.key ? -1 : 1))
    .slice(0, MOST_ROWS);
  const all = sum(found.map((one) => one.all)) || 1;
  return found.map((one, at) => ({ ...one, share: Math.round((one.all / all) * 1000) / 10, rank: at + 1 }));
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

function addonsOf(days: ReadonlyArray<readonly AddonRow[]>): AddonRow[] {
  const told = days.filter(({ length }) => length);
  return byKey(told, ({ id }) => id)
    .map(({ key: id, rows }) => {
      const mean = (what: 'on' | 'used') => steady(sum(rows.map(([row]) => row?.[what] ?? 0)) / told.length);
      return { id, on: mean('on'), used: mean('used') };
    })
    .sort((a, b) => b.used - a.used || b.on - a.on || (a.id < b.id ? -1 : 1))
    .slice(0, MOST_ROWS)
    .map(({ id, on, used }, at) => ({ id, on: Math.round(on), used: Math.round(used), rank: at + 1 }));
}

/** Kept code this many points below the best effort's still counts. */
const POINTS = 10;
/** Limits this close to the least are the same; a hair more, since 0.7 x 1.1 is not 0.77 to the last digit. */
const CLOSE = 1.1 * (1 + 1e-9);

/** Which of a model's efforts, the lowest first, is worth it: of those whose kept code counts, the one that takes the least
 *  of the limit; of those as close to it, the quickest, and of these the lowest. The server's own choice for its periods. */
export function sweetSpot(efforts: readonly EffortRow[]): string | undefined {
  if (efforts.length < 2) return undefined;
  const best = Math.max(...efforts.map(({ kept }) => kept));
  const good = efforts.flatMap(({ effort, kept, limit, ms = Number.POSITIVE_INFINITY }) =>
    kept >= best - POINTS && limit !== undefined ? [{ effort, limit, ms }] : []
  );
  const least = Math.min(...good.map(({ limit }) => limit));
  const [first, ...others] = good.filter(({ limit }) => limit <= least * CLOSE);
  return first && others.reduce((quickest, one) => (one.ms < quickest.ms ? one : quickest), first).effort;
}

const speedOf = (days: OnDays<SpeedFigures>) =>
  mediansOf(
    days,
    SPEED_FACTS.map(({ key }) => key)
  );
function coursesOf(days: OnDays<SpeedFigures>): TrendCourses | null {
  const courses = TREND_FACTS.map((fact) => [fact, toldOn(days, fact)] as const);
  return courses.some(([, course]) => course) ? Object.fromEntries(courses) : null;
}
const takenOf = (days: OnDays<Told<EffortFact>>) => {
  const { kept, ...taken } = mediansOf(days, ['kept', 'limit', 'ms', 'tokens']) ?? {};
  return kept === undefined ? null : { kept, ...taken };
};

/** `days`: the figures of each day of `range`, null for one without. What moved against days before is not known of them. */
export function rangeFigures(days: ReadonlyArray<StatsFigures | null>, range: DayRange): StatsFigures {
  const known = days.filter((day) => day !== null);
  const daysOf = <T>(read: (day: StatsFigures) => readonly T[] | undefined): OnDays<T> =>
    days.map((day) => (day && read(day)) ?? []);
  const agents = new Set(
    known.flatMap(({ share, speed, few }) => [share, speed, few.speed].flatMap((one) => [...one.keys()]))
  );
  const byAgent = <T>(read: (agent: string) => T[]) => new Map([...agents].map((agent) => [agent, read(agent)]));
  const speedsOn = (agent: string) =>
    byKey(
      daysOf(({ speed, few }) => [...(speed.get(agent) ?? []), ...(few.speed.get(agent) ?? [])]),
      modelOf
    );
  const languages = daysOf(({ languages, few }) => [...languages, ...few.languages]);
  return {
    period: days.length,
    from: range.startDay,
    to: range.endDay,
    firstDay: range.startDay,
    share: byAgent((agent) => {
      const tables = daysOf(({ share }) => share.get(agent));
      return meansOf(tables, modelOf).map(({ last: { model, maker }, rows, share, rank }) => ({
        ...{ model, maker, effort: mostOf(rows.map(([row]) => row?.effort)), share, rank },
        // A model nobody used on a day others were used has a share of 0 there.
        course: tables.map(({ length }, at) => (length ? (rows[at]?.[0]?.share ?? 0) : null)),
      }));
    }),
    speed: byAgent((agent) =>
      speedsOn(agent).flatMap(({ last: { model, maker }, rows }) => {
        const [own, efforts] = [speedOf(rows), byEffort(rows, speedOf)];
        return own || efforts.length ? [{ model, maker, ...own, efforts }] : [];
      })
    ),
    languages: [...new Set(languages.flat().map(({ lang }) => lang))]
      .sort((a, b) => Number(a === 'other') - Number(b === 'other'))
      .map((lang) => {
        const own = languages.map((some) => some.flatMap((one) => (one.lang === lang ? one.rows : [])));
        const rows = byKey(own, modelOf).flatMap(({ last: { model, maker }, rows }) => {
          const { kept } = mediansOf(rows, ['kept']) ?? {};
          return kept === undefined ? [] : [{ model, maker, kept }];
        });
        return { lang, rows: rows.sort((a, b) => b.kept - a.kept || (a.model < b.model ? -1 : 1)) };
      })
      .filter(({ rows }) => rows.length),
    trend: speedsOn('all').flatMap(({ last: { model, maker }, rows }) => {
      const [own, efforts] = [coursesOf(rows), byEffort(rows, coursesOf)];
      return own || efforts.length ? [{ model, maker, ...own, efforts }] : [];
    }),
    sweet: byKey(
      daysOf(({ sweet, few }) => [...sweet, ...few.sweet]),
      modelOf
    ).flatMap(({ last: { model, maker }, rows }) => {
      const efforts = byEffort(rows, takenOf);
      // One effort alone has nothing to be compared with.
      return efforts.length > 1 ? [{ model, maker, sweet: sweetSpot(efforts), efforts }] : [];
    }),
    plans: meansOf(
      daysOf((day) => day.plans),
      ({ provider }) => provider
    ).map(({ key: provider, rows, share }) => ({
      ...{ provider, share },
      tiers: meansOf(
        rows.map(([row]) => row?.tiers ?? []),
        ({ tier }) => tier
      ).map((tier) => ({ tier: tier.key, share: tier.share })),
    })),
    mix: meansOf(
      daysOf((day) => day.mix),
      ({ members }) => members.join(' ')
    ).map(({ last: { members }, share, rank }) => ({ members, share, rank })),
    extensions: addonsOf(known.map((day) => day.extensions)),
    connectors: addonsOf(known.map((day) => day.connectors)),
    value: byKey(
      daysOf((day) => day.value),
      ({ provider, tier }) => `${provider} ${tier}`
    ).map(({ last: { provider, tier, usd }, rows }) => {
      const factor = median(rows.flatMap(([row]) => row?.factor ?? []));
      return {
        ...{ provider, tier, usd },
        worth: Math.round(median(rows.flatMap(([row]) => row?.worth ?? []))),
        factor: factor < 10 ? Math.round(factor * 10) / 10 : Math.round(factor),
        course: rows.map(([row]) => row?.factor ?? null),
      };
    }),
    few: { speed: new Map(), languages: [], sweet: [] },
  };
}

/** What the days of a range say together, once every one of them is answered. */
export function rangeAnswer(
  days: ReadonlyArray<SharedFigures | undefined>,
  range: DayRange
): SharedFigures | undefined {
  if (days.includes(undefined)) return undefined;
  if (days.includes('offline')) return 'offline';
  const figures = days.map((day) => (typeof day === 'object' ? day : null));
  return figures.some((day) => day) ? rangeFigures(figures, range) : 'few';
}

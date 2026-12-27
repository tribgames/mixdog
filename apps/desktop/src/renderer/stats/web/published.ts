import { createContext, useContext, useEffect, useSyncExternalStore } from 'react';

import type { UseFigures } from '../stats-content';
import { readStatsFigures, type StatsFigures, type StatsPeriod } from '../stats-figures';

/** As long as the page waits for its other figures. */
const ANSWER_MS = 10_000;

type Known = Partial<Record<StatsPeriod, StatsFigures | 'few' | 'offline'>>;

/** The files the server publishes, as they are read by the page itself. `ask` looks for the ones in use, `onWanted` is
 *  called when others come into use or somebody presses "try again": when to ask is decided outside. */
export function publishedFigures(onWanted: () => void) {
  let known: Known = {};
  let wanted: readonly StatsPeriod[] = [];
  const tags = new Map<StatsPeriod, string>();
  const answered = new Map<StatsPeriod, number>();
  const asking = new Map<StatsPeriod, Promise<number | null>>();
  const readers = new Set<() => void>();
  const put = (period: StatsPeriod, figures: Known[StatsPeriod]) => {
    if (known[period] === figures) return;
    known = { ...known, [period]: figures };
    for (const reader of readers) reader();
  };

  async function read(period: StatsPeriod): Promise<void> {
    const tag = tags.get(period);
    const answer = await fetch(`/v1/public/${period}.json`, {
      cache: 'no-store',
      headers: tag ? { 'If-None-Match': tag } : {},
      signal: AbortSignal.timeout(ANSWER_MS),
    });
    if (answer.status === 404) put(period, 'few');
    else if (answer.status !== 304) {
      if (!answer.ok) throw new Error(String(answer.status));
      put(period, readStatsFigures(JSON.parse((await answer.json()).signed)) ?? 'few');
    }
    const next = answer.headers.get('ETag');
    if (next) tags.set(period, next);
    else tags.delete(period);
    answered.set(period, Date.now());
  }
  /** Null once it is answered. What is in sight stays there while the server is out of reach: then, since when it is so. */
  const look = (period: StatsPeriod) => {
    const under = asking.get(period);
    if (under) return under;
    const look = read(period)
      .then(() => null)
      .catch(() => {
        const since = answered.get(period);
        if (since === undefined) put(period, 'offline');
        return since ?? null;
      })
      .finally(() => asking.delete(period));
    asking.set(period, look);
    return look;
  };

  return {
    known: () => known,
    subscribe(reader: () => void) {
      readers.add(reader);
      return () => void readers.delete(reader);
    },
    want(periods: readonly StatsPeriod[]) {
      wanted = periods;
      onWanted();
    },
    again: onWanted,
    /** Of figures that could not be asked for, when they were read; null when all in sight are as the server has them. */
    ask: async () => {
      const old = (await Promise.all(wanted.map(look))).filter((since) => since !== null);
      return old.length ? Math.min(...old) : null;
    },
  };
}

export const Published = createContext(publishedFigures(() => undefined));

export const usePublishedFigures: UseFigures = (_api, periods) => {
  const published = useContext(Published);
  const known = useSyncExternalStore(published.subscribe, published.known);
  const names = periods.join();
  useEffect(() => {
    published.want(names.split(',').map((name) => Number(name) as StatsPeriod));
  }, [published, names]);
  return { of: (period) => known[period], again: published.again };
};

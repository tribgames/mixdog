import { createContext, useContext, useEffect, useSyncExternalStore } from 'react';

import type { UseFigures } from '../stats-content';
import { readStatsFigures, STATS_PERIODS, type StatsFigures, type StatsSpan } from '../stats-figures';

/** As long as the page waits for its other figures. */
const ANSWER_MS = 10_000;

type Known = Partial<Record<StatsSpan, StatsFigures | 'few' | 'offline'>>;

/** The files the server publishes, as they are read by the page itself. `ask` looks for the ones in use, `onWanted` is
 *  called when others come into use or somebody presses "try again": when to ask is decided outside. */
export function publishedFigures(onWanted: () => void) {
  let known: Known = {};
  let wanted: readonly StatsSpan[] = [];
  const tags = new Map<StatsSpan, string>();
  const answered = new Map<StatsSpan, number>();
  const asking = new Map<StatsSpan, Promise<number | null>>();
  const readers = new Set<() => void>();
  const put = (span: StatsSpan, figures: Known[StatsSpan]) => {
    if (known[span] === figures) return;
    known = { ...known, [span]: figures };
    for (const reader of readers) reader();
  };

  async function read(span: StatsSpan): Promise<void> {
    const tag = tags.get(span);
    const answer = await fetch(`/v1/public/${span}.json`, {
      cache: 'no-store',
      headers: tag ? { 'If-None-Match': tag } : {},
      signal: AbortSignal.timeout(ANSWER_MS),
    });
    if (answer.status === 404) put(span, 'few');
    else if (answer.status !== 304) {
      if (!answer.ok) throw new Error(String(answer.status));
      put(span, readStatsFigures(JSON.parse((await answer.json()).signed), span) ?? 'few');
    }
    const next = answer.headers.get('ETag');
    if (next) tags.set(span, next);
    else tags.delete(span);
    answered.set(span, Date.now());
  }
  /** Null once it is answered. What is in sight stays there while the server is out of reach: then, since when it is so. A
   *  day that is over is asked for once. */
  const look = (span: StatsSpan) => {
    if (typeof span === 'string' && answered.has(span)) return null;
    const under = asking.get(span);
    if (under) return under;
    const look = read(span)
      .then(() => null)
      .catch(() => {
        const since = answered.get(span);
        if (since === undefined) put(span, 'offline');
        return since ?? null;
      })
      .finally(() => asking.delete(span));
    asking.set(span, look);
    return look;
  };

  return {
    known: () => known,
    subscribe(reader: () => void) {
      readers.add(reader);
      return () => void readers.delete(reader);
    },
    want(spans: readonly StatsSpan[]) {
      wanted = spans;
      onWanted();
    },
    again: onWanted,
    /** Of figures that could not be asked for, when they were read; null when all in sight are as the server has them, and
     *  where the page has none and says so itself: the file of 1 day may be there for the days to choose from alone. */
    ask: async () => {
      const spans = wanted;
      const old = (await Promise.all(spans.map(look))).filter((since) => since !== null);
      if (spans.some((span) => span !== 1 && known[span] === 'offline')) return null;
      return old.length ? Math.min(...old) : null;
    },
  };
}

export const Published = createContext(publishedFigures(() => undefined));

export const usePublishedFigures: UseFigures = (_api, spans) => {
  const published = useContext(Published);
  const known = useSyncExternalStore(published.subscribe, published.known);
  const names = spans.join();
  useEffect(() => {
    published.want(
      names.split(',').map((name) => ([1, ...STATS_PERIODS] as const).find((one) => `${one}` === name) ?? name)
    );
  }, [published, names]);
  // The page around says itself since when the server is out of reach (`ask`).
  return { of: (span) => known[span], isAwaited: () => true, since: null, again: published.again };
};

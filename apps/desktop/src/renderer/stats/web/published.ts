import { createContext, useContext, useEffect, useSyncExternalStore } from 'react';

import type { UseFigures } from '../stats-content';
import { mayStillCome, readStatsFigures, type StatsFigures, type StatsSpan } from '../stats-figures';

/** As long as the page waits for its other figures. */
const ANSWER_MS = 10_000;

type Known = Partial<Record<StatsSpan, StatsFigures | 'few' | 'offline'>>;

/** The files the server publishes, as they are read by the page itself. `ask` looks for the ones in use, `onWanted` is
 *  called when others come into use or somebody presses "try again": when to ask is decided outside. */
export function publishedFigures(onWanted: () => void) {
  let known: Known = {};
  let wanted: { spans: readonly StatsSpan[]; extra: readonly StatsSpan[] } = { spans: [], extra: [] };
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
   *  day that is over is asked for once, unless its file might still come when it was last answered. */
  const look = (span: StatsSpan) => {
    const at = answered.get(span);
    if (typeof span === 'string' && at !== undefined && !(known[span] === 'few' && mayStillCome(span, at))) return null;
    const under = asking.get(span);
    if (under) return under;
    const look = read(span)
      .then(() => null)
      .catch(() => {
        const since = answered.get(span);
        if (since === undefined) put(span, 'offline');
        return typeof known[span] === 'object' ? (since ?? null) : null;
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
    /** `spans`: what the page is of; `extra`: what it can do without. */
    want(next: typeof wanted) {
      wanted = next;
      onWanted();
    },
    again: onWanted,
    /** Of figures that could not be asked for, when they were read; null when all in sight are as the server has them, and
     *  where the page has none and says so itself. */
    ask: async () => {
      const { spans, extra } = wanted;
      const old = (await Promise.all([...new Set([...extra, ...spans])].map(look))).filter((since) => since !== null);
      if (spans.some((span) => known[span] === 'offline')) return null;
      return old.length ? Math.min(...old) : null;
    },
  };
}

export const Published = createContext(publishedFigures(() => undefined));

export const usePublishedFigures: UseFigures = (_api, spans, extra) => {
  const published = useContext(Published);
  const known = useSyncExternalStore(published.subscribe, published.known);
  const wanted = JSON.stringify({ spans, extra });
  useEffect(() => published.want(JSON.parse(wanted)), [published, wanted]);
  // The page around says itself since when the server is out of reach (`ask`).
  return { of: (span) => known[span], isAwaited: () => true, since: null, again: published.again };
};

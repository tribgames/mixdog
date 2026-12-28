import { useCallback, useEffect, useRef, useState } from 'react';

import { record } from '../record-utils';
import { readStatsFigures, type StatsFigures, type StatsSpan } from './stats-figures';
import type { StatsApi } from './stats-routes';

/** What the core answered for a period or a day: figures, none yet (`few`), or none because the server is out of reach. */
export type SharedFigures = StatsFigures | 'few' | 'offline';

interface Answer {
  figures: SharedFigures;
  /** The figures as they came: the same text is the same figures. */
  text?: string;
  /** After joining: the first `report` is not taken yet, or it is and the `file` with it is about to come. */
  awaits?: unknown;
}
const OFFLINE: Answer = { figures: 'offline' };
const AGAIN_MS = 3_000;
/** What is in sight is asked for anew no more often: as often as the app looks for an update. An answer that nothing changed
 *  has no file in it. */
const NEWER_MS = 5 * 60_000;

const isHidden = () => document.visibilityState === 'hidden';

async function readFigures(api: StatsApi | undefined, span: StatsSpan, held?: true): Promise<Answer> {
  const query = { ...(typeof span === 'string' ? { day: span } : { period: span }), ...(held && { held }) };
  const [answer] = (await api?.readCapabilities?.([{ capability: 'getSharedStats', args: [query] }])) ?? [];
  if (!answer?.ok) return OFFLINE;
  const { figures, unreachable, sharing } = record(answer.value);
  const { awaits } = record(sharing);
  const read = readStatsFigures(figures);
  if (read) return { figures: read, text: JSON.stringify(figures), awaits };
  return { figures: unreachable === true ? 'offline' : 'few', awaits };
}

/** The figures of the wanted periods and days, and newer ones while they are in sight and the window is not hidden; after
 *  joining until the person's own are in. What the core holds of them stands until they are answered. undefined: not
 *  answered yet. */
export function useSharedFigures(api: StatsApi | undefined, wanted: readonly StatsSpan[]) {
  const [read, setRead] = useState<Partial<Record<StatsSpan, SharedFigures>>>({});
  /** When each was asked for last. */
  const asked = useRef(new Map<StatsSpan, number>());
  const following = useRef(new Set<StatsSpan>());
  const texts = useRef(new Map<StatsSpan, string | undefined>());
  const inSight = useRef(wanted);
  const live = useRef(true);
  useEffect(() => {
    live.current = true;
    return () => {
      live.current = false;
    };
  }, []);
  const show = useCallback((span: StatsSpan, answer?: Answer) => {
    texts.current.set(span, answer?.text);
    if (live.current) setRead((now) => ({ ...now, [span]: answer?.figures }));
  }, []);
  const follow = useCallback(
    async (span: StatsSpan, awaited: unknown) => {
      if (!awaited || following.current.has(span)) return;
      following.current.add(span);
      let renewed = false;
      for (let awaits: unknown = awaited; awaits; ) {
        await new Promise((resolve) => setTimeout(resolve, AGAIN_MS));
        if (!live.current) break;
        if (isHidden() || !inSight.current.includes(span)) {
          // Asked for as soon as it is in sight again.
          asked.current.set(span, 0);
          break;
        }
        // Until the report is taken, the server has nothing new to say.
        const answer = await readFigures(api, span, awaits === 'report' ? true : undefined).catch(() => OFFLINE);
        const changed = Boolean(answer.text) && answer.text !== texts.current.get(span);
        if (changed) show(span, answer);
        // The days before joining may come in two files: it ends with one that stays the same.
        if (awaits === 'file' && renewed && !changed) break;
        renewed ||= changed && awaits === 'file';
        awaits = answer.awaits;
      }
      following.current.delete(span);
    },
    [api, show]
  );
  const ask = useCallback(
    async (span: StatsSpan) => {
      asked.current.set(span, Date.now());
      show(span);
      const newest = readFigures(api, span).catch(() => OFFLINE);
      const held = readFigures(api, span, true).catch(() => OFFLINE);
      const first = await Promise.race([newest, held]);
      if (first.text) show(span, first);
      const last = await newest;
      // Held figures stay where the server is out of reach, and are not drawn again where they are the newest.
      if (!first.text || (last.text && last.text !== first.text)) show(span, last);
      void follow(span, last.awaits);
    },
    [api, show, follow]
  );
  /** Newer figures take the place of the ones there are; without any, those stay. */
  const renew = useCallback(
    async (span: StatsSpan) => {
      asked.current.set(span, Date.now());
      const answer = await readFigures(api, span).catch(() => OFFLINE);
      if (answer.text && answer.text !== texts.current.get(span)) show(span, answer);
      void follow(span, answer.awaits);
    },
    [api, show, follow]
  );
  useEffect(() => {
    inSight.current = wanted;
    for (const span of wanted) if (!asked.current.has(span)) void ask(span);
  });
  const names = wanted.join();
  // biome-ignore lint/correctness/useExhaustiveDependencies: what comes into sight may have been asked for long ago
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const look = () => {
      clearTimeout(timer);
      if (isHidden()) return;
      const dueIn = (span: StatsSpan) => (asked.current.get(span) ?? 0) + NEWER_MS - Date.now();
      for (const span of inSight.current) if (dueIn(span) <= 0) void renew(span);
      timer = setTimeout(look, Math.min(...inSight.current.map(dueIn)));
    };
    look();
    document.addEventListener('visibilitychange', look);
    return () => {
      clearTimeout(timer);
      document.removeEventListener('visibilitychange', look);
    };
  }, [names, renew]);
  return {
    of: (span: StatsSpan) => read[span],
    again: () => {
      for (const span of wanted) void ask(span);
    },
  };
}

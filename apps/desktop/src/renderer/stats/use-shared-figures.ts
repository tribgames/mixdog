import { useCallback, useEffect, useRef, useState } from 'react';

import { record } from '../record-utils';
import { useStatsSharing } from '../shared-stats';
import { readStatsFigures, type StatsFigures, type StatsPeriod } from './stats-figures';
import type { StatsApi } from './stats-routes';

/** What the core answered for a period: figures, none yet (`few`), or none because the server is out of reach. */
type SharedFigures = StatsFigures | 'few' | 'offline';

interface Answer {
  figures: SharedFigures;
  /** The figures as they came: the same text is the same figures. */
  text?: string;
  /** After joining: the first `report` is not taken yet, or it is and the `file` with it is about to come. */
  awaits?: unknown;
}
const OFFLINE: Answer = { figures: 'offline' };
const AGAIN_MS = 3_000;

async function readFigures(api: StatsApi | undefined, query: { period: StatsPeriod; held?: true }): Promise<Answer> {
  const [answer] = (await api?.readCapabilities?.([{ capability: 'getSharedStats', args: [query] }])) ?? [];
  if (!answer?.ok) return OFFLINE;
  const { figures, unreachable, sharing } = record(answer.value);
  const { awaits } = record(sharing);
  const read = readStatsFigures(figures);
  if (read) return { figures: read, text: JSON.stringify(figures), awaits };
  return { figures: unreachable === true ? 'offline' : 'few', awaits };
}

/** The figures of the wanted periods. Each is asked of the server once while the window is open, and after joining until
 *  the person's own are in; what the core holds of it stands until then. undefined: not answered yet. */
export function useSharedFigures(api: StatsApi | undefined, wanted: readonly StatsPeriod[]) {
  const [read, setRead] = useState<Partial<Record<StatsPeriod, SharedFigures>>>({});
  const asked = useRef(new Set<StatsPeriod>());
  const following = useRef(new Set<StatsPeriod>());
  const texts = useRef(new Map<StatsPeriod, string | undefined>());
  const inSight = useRef(wanted);
  const live = useRef(true);
  useEffect(() => {
    live.current = true;
    return () => {
      live.current = false;
    };
  }, []);
  const show = useCallback((period: StatsPeriod, answer?: Answer) => {
    texts.current.set(period, answer?.text);
    if (live.current) setRead((now) => ({ ...now, [period]: answer?.figures }));
  }, []);
  const follow = useCallback(
    async (period: StatsPeriod, awaited: unknown) => {
      if (!awaited || following.current.has(period)) return;
      following.current.add(period);
      let renewed = false;
      for (let awaits: unknown = awaited; awaits; ) {
        await new Promise((resolve) => setTimeout(resolve, AGAIN_MS));
        if (!live.current) break;
        if (!inSight.current.includes(period)) {
          // Asked for when it is chosen again.
          asked.current.delete(period);
          break;
        }
        // Until the report is taken, the server has nothing new to say.
        const answer = await readFigures(api, awaits === 'report' ? { period, held: true } : { period }).catch(
          () => OFFLINE
        );
        const changed = Boolean(answer.text) && answer.text !== texts.current.get(period);
        if (changed) show(period, answer);
        // The days before joining may come in two files: it ends with one that stays the same.
        if (awaits === 'file' && renewed && !changed) break;
        renewed ||= changed && awaits === 'file';
        awaits = answer.awaits;
      }
      following.current.delete(period);
    },
    [api, show]
  );
  const ask = useCallback(
    async (period: StatsPeriod) => {
      asked.current.add(period);
      show(period);
      const newest = readFigures(api, { period }).catch(() => OFFLINE);
      const held = readFigures(api, { period, held: true }).catch(() => OFFLINE);
      const first = await Promise.race([newest, held]);
      if (first.text) show(period, first);
      const last = await newest;
      // Held figures stay where the server is out of reach, and are not drawn again where they are the newest.
      if (!first.text || (last.text && last.text !== first.text)) show(period, last);
      void follow(period, last.awaits);
    },
    [api, show, follow]
  );
  useEffect(() => {
    inSight.current = wanted;
    for (const period of wanted) if (!asked.current.has(period)) void ask(period);
  });
  const joined = useStatsSharing()?.joined;
  const wasJoined = useRef(joined);
  useEffect(() => {
    if (joined && wasJoined.current === false) for (const period of inSight.current) void follow(period, 'report');
    wasJoined.current = joined;
  }, [joined, follow]);
  return {
    of: (period: StatsPeriod) => read[period],
    again: () => {
      for (const period of wanted) void ask(period);
    },
  };
}

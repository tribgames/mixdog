import { useCallback, useEffect, useRef, useState } from 'react';

import { record } from '../record-utils';
import { readStatsFigures, type StatsFigures, type StatsPeriod } from './stats-figures';
import type { StatsApi } from './stats-routes';

/** What the core answered for a period: figures, none yet (`few`), or none because the server is out of reach. */
type SharedFigures = StatsFigures | 'few' | 'offline';

interface Answer {
  figures: SharedFigures;
  /** The figures as they came: the same text is the same figures. */
  text?: string;
}
const OFFLINE: Answer = { figures: 'offline' };

async function readFigures(api: StatsApi | undefined, query: { period: StatsPeriod; held?: true }): Promise<Answer> {
  const [answer] = (await api?.readCapabilities?.([{ capability: 'getSharedStats', args: [query] }])) ?? [];
  if (!answer?.ok) return OFFLINE;
  const { figures, unreachable } = record(answer.value);
  const read = readStatsFigures(figures);
  if (read) return { figures: read, text: JSON.stringify(figures) };
  return unreachable === true ? OFFLINE : { figures: 'few' };
}

/** The figures of the wanted periods. Each is asked of the server once while the window is open; what the core holds
 *  of it stands until then. undefined: not answered yet. */
export function useSharedFigures(api: StatsApi | undefined, wanted: readonly StatsPeriod[]) {
  const [read, setRead] = useState<Partial<Record<StatsPeriod, SharedFigures>>>({});
  const asked = useRef(new Set<StatsPeriod>());
  const live = useRef(true);
  useEffect(() => {
    live.current = true;
    return () => {
      live.current = false;
    };
  }, []);
  const ask = useCallback(
    async (period: StatsPeriod) => {
      asked.current.add(period);
      const show = (figures?: SharedFigures) => {
        if (live.current) setRead((now) => ({ ...now, [period]: figures }));
      };
      show();
      const newest = readFigures(api, { period }).catch(() => OFFLINE);
      const held = readFigures(api, { period, held: true }).catch(() => OFFLINE);
      const first = await Promise.race([newest, held]);
      if (first.text) show(first.figures);
      const last = await newest;
      // Held figures stay where the server is out of reach, and are not drawn again where they are the newest.
      if (!first.text || (last.text && last.text !== first.text)) show(last.figures);
    },
    [api]
  );
  useEffect(() => {
    for (const period of wanted) if (!asked.current.has(period)) void ask(period);
  });
  return {
    of: (period: StatsPeriod) => read[period],
    again: () => {
      for (const period of wanted) void ask(period);
    },
  };
}

import { useCallback, useEffect, useRef, useState } from 'react';

import { record } from '../record-utils';
import { readStatsFigures, type StatsFigures, type StatsPeriod } from './stats-figures';
import type { StatsApi } from './stats-routes';

/** What the core answered for a period: figures, none yet (`few`), or none because the server is out of reach. */
export type SharedFigures = StatsFigures | 'few' | 'offline';

async function readFigures(api: StatsApi | undefined, period: StatsPeriod): Promise<SharedFigures> {
  const [answer] = (await api?.readCapabilities?.([{ capability: 'getSharedStats', args: [{ period }] }])) ?? [];
  if (!answer?.ok) return 'offline';
  const { figures, unreachable } = record(answer.value);
  return readStatsFigures(figures) ?? (unreachable === true ? 'offline' : 'few');
}

/** The figures of the wanted periods, each read once while the window is open; the core keeps them, so a period read
 *  before costs nothing. undefined: not answered yet. */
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
    (period: StatsPeriod) => {
      asked.current.add(period);
      setRead((now) => ({ ...now, [period]: undefined }));
      void readFigures(api, period)
        .catch((): SharedFigures => 'offline')
        .then((figures) => {
          if (live.current) setRead((now) => ({ ...now, [period]: figures }));
        });
    },
    [api]
  );
  useEffect(() => {
    for (const period of wanted) if (!asked.current.has(period)) ask(period);
  });
  return { of: (period: StatsPeriod) => read[period], again: () => wanted.forEach(ask) };
}

import { useEffect, useState } from 'react';

import { readStatsSharing, useStatsSharing } from '../shared-stats';
import { afterStartupReads } from '../startup-reads';

const OFFERED_KEY = 'mixdog.desktop.stats-offered';

function keptOffer(): boolean {
  try {
    return window.localStorage.getItem(OFFERED_KEY) === '1';
  } catch {
    return false;
  }
}

/** Whether the statistics have an entry: the core knows a server for them. It is asked once the app stands; until then
 *  the last answer counts, so the rail keeps its places. */
export function useStatsEntry(): boolean {
  const sharing = useStatsSharing();
  const [kept] = useState(keptOffer);
  useEffect(() => afterStartupReads(() => void readStatsSharing()), []);
  const offered = sharing ? sharing.offered : kept;
  useEffect(() => {
    if (!sharing) return;
    try {
      if (offered) window.localStorage.setItem(OFFERED_KEY, '1');
      else window.localStorage.removeItem(OFFERED_KEY);
    } catch {
      /* without a store the entry comes with the answer */
    }
  }, [sharing, offered]);
  return offered;
}

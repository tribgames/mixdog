import { useEffect } from 'react';

import { readStatsSharing, useStatsSharing } from '../shared-stats';
import { afterStartupReads } from '../startup-reads';

/** Whether the statistics have an entry: only while the core says that it knows a server for them. It is asked once the
 *  app stands, and again when its connection is back. */
export function useStatsEntry(): boolean {
  useEffect(() => {
    let unfollow: (() => void) | undefined;
    const cancel = afterStartupReads(() => {
      void readStatsSharing();
      unfollow = window.mixdogDesktop?.sections?.subscribe((push) => {
        if (push.kind === 'status' && push.status === 'ready') void readStatsSharing();
      });
    });
    return () => {
      cancel();
      unfollow?.();
    };
  }, []);
  return useStatsSharing()?.offered === true;
}

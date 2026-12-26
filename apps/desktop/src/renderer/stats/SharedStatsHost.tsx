import { lazy, Suspense, useEffect, useState } from 'react';

import { OPEN_SHARED_STATS_EVENT } from '../shared-stats-window';
import type { SettingsSection } from '../slash-commands';

const StatsWindow = lazy(() => import('./StatsWindow'));

/** Where `openSharedStats()` opens the statistics; nothing of them is loaded before. */
export function SharedStatsHost({ openSettings }: { openSettings?(section: SettingsSection): void }) {
  const [open, setOpen] = useState(false);
  useEffect(() => {
    const show = () => setOpen(true);
    window.addEventListener(OPEN_SHARED_STATS_EVENT, show);
    return () => window.removeEventListener(OPEN_SHARED_STATS_EVENT, show);
  }, []);
  if (!open) return null;
  return (
    <Suspense fallback={null}>
      <StatsWindow onOpenSettings={openSettings} onClose={() => setOpen(false)} />
    </Suspense>
  );
}

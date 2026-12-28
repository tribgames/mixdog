import { readStatsSharing, statsJoined } from './shared-stats';

export const OPEN_SHARED_STATS_EVENT = 'mixdog:open-shared-stats';
export const ASK_SHARED_STATS_EVENT = 'mixdog:ask-shared-stats';

/** Opens the statistics everybody who takes part shares. Who does not is asked to instead (useStatsQuestion). */
export function openSharedStats(): void {
  const open = () =>
    window.dispatchEvent(new window.Event(statsJoined() ? OPEN_SHARED_STATS_EVENT : ASK_SHARED_STATS_EVENT));
  if (statsJoined()) open();
  // Another window or device may have joined since this one read it.
  else void readStatsSharing().then(open);
}

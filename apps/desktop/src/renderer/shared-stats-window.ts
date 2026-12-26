export const OPEN_SHARED_STATS_EVENT = 'mixdog:open-shared-stats';

/** Opens the statistics everybody who takes part shares. */
export function openSharedStats(): void {
  window.dispatchEvent(new window.Event(OPEN_SHARED_STATS_EVENT));
}

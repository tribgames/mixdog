// Taking part in the shared statistics: what the core says about it (`stats/*`).
import { useSyncExternalStore } from 'react';

import type { DesktopApi } from '../shared/contract';
import { record } from './record-utils';
import { desktopBridge } from './settings/desktop-bridge';

export interface StatsSharing {
  /** The core knows a server for them; without one nothing of the statistics shows. */
  offered: boolean;
  joined: boolean;
}

/** null while the core has not said it, or no longer says it. */
let sharing: StatsSharing | null = null;
const listeners = new Set<() => void>();

const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
};

function take(next: StatsSharing | null): void {
  sharing = next;
  for (const listener of listeners) listener();
}

/** Asks the core. Never at the start of the app: the statistics cost it nothing. */
export async function readStatsSharing(): Promise<void> {
  const [answer] =
    (await desktopBridge<Partial<DesktopApi>>()
      ?.readCapabilities?.([{ capability: 'getSharedStats', args: [{}] }])
      .catch(() => [])) ?? [];
  const { offered, joined } = record(answer?.ok ? record(answer.value).sharing : null);
  take(typeof offered === 'boolean' ? { offered, joined: joined === true } : null);
}

export const useStatsSharing = (): StatsSharing | null =>
  useSyncExternalStore(
    subscribe,
    () => sharing,
    () => null
  );

export function _forgetStatsForTest(): void {
  sharing = null;
}

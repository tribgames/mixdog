// Taking part in the shared statistics: what the core says about it (`stats/*`), and whether it was asked here.
import { useSyncExternalStore } from 'react';

import type { DesktopApi } from '../shared/contract';
import { record } from './record-utils';
import { desktopBridge } from './settings/desktop-bridge';

const ASKED_KEY = 'mixdog.desktop.stats-asked';

export interface StatsSharing {
  /** The core knows a server for them; without one nothing of the statistics shows. */
  offered: boolean;
  joined: boolean;
}

const NOT_OFFERED: StatsSharing = { offered: false, joined: false };

/** null until it was read. */
let sharing: StatsSharing | null = null;
let asked = false;
const listeners = new Set<() => void>();

const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
};

function take(value: unknown): StatsSharing {
  const { offered, joined } = record(value);
  sharing = { offered: offered === true, joined: joined === true };
  // Whoever joined, on whatever device, has answered.
  if (sharing.joined) markStatsAsked();
  for (const listener of listeners) listener();
  return sharing;
}

/** Asks the core. Never at the start of the app: the statistics cost it nothing. */
export async function readStatsSharing(): Promise<void> {
  try {
    const [answer] =
      (await desktopBridge<Partial<DesktopApi>>()?.readCapabilities?.([
        { capability: 'getSharedStats', args: [{}] },
      ])) ?? [];
    take(answer?.ok ? record(answer.value).sharing : NOT_OFFERED);
  } catch {
    // An older core does not know the call.
    take(NOT_OFFERED);
  }
}

export async function setStatsSharing(enabled: boolean): Promise<StatsSharing> {
  const answer = await desktopBridge<Partial<DesktopApi>>()?.invokeCapability?.({
    capability: 'setStatsSharing',
    args: [enabled],
  });
  return take(answer?.value);
}

export const useStatsSharing = (): StatsSharing | null =>
  useSyncExternalStore(
    subscribe,
    () => sharing,
    () => null
  );

/** Asked once, whatever the answer: it does not come again. */
export function markStatsAsked(): void {
  asked = true;
  try {
    window.localStorage.setItem(ASKED_KEY, '1');
  } catch {
    /* the in-memory mark still holds for this run */
  }
}

export function statsAsked(): boolean {
  try {
    return asked || window.localStorage.getItem(ASKED_KEY) !== null;
  } catch {
    return asked;
  }
}

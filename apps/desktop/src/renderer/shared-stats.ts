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

/** null until it was read, and with a core that does not know the call. */
let sharing: StatsSharing | null = null;
let asked = false;
const listeners = new Set<() => void>();

const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
};

function show(next: StatsSharing | null): void {
  sharing = next;
  for (const listener of listeners) listener();
}

function take(value: unknown): StatsSharing {
  const { offered, joined, asked: answered } = record(value);
  const said = { offered: offered === true, joined: joined === true };
  // Whoever answered, on whatever client of the core, is not asked again.
  if (said.joined || answered === true) markStatsAsked();
  show(said);
  return said;
}

/** Asks the core. Never before the start of the app is over: the statistics cost it nothing. What stays unanswered (a
 *  connection was gone) leaves things as they were. */
export async function readStatsSharing(): Promise<void> {
  const [answer] =
    (await desktopBridge<Partial<DesktopApi>>()
      ?.readCapabilities?.([{ capability: 'getSharedStats', args: [{}] }])
      .catch(() => [])) ?? [];
  if (answer?.ok) take(record(answer.value).sharing);
  else if (answer) show(null);
}

export async function setStatsSharing(enabled: boolean): Promise<StatsSharing> {
  const answer = await desktopBridge<Partial<DesktopApi>>()?.invokeCapability?.({
    capability: 'setStatsSharing',
    args: [enabled],
  });
  return take(answer?.value);
}

export const statsJoined = (): boolean => sharing?.joined === true;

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

export function _forgetStatsForTest(): void {
  sharing = null;
  asked = false;
}

import { useEffect, useRef, useState } from 'react';

import type { DesktopApi } from '../../shared/contract';
import { subscribeSetupChanges } from '../setup-change-refresh';
import { followSettingsReadConnection, startSettingsReadRecovery } from './read-recovery';
import {
  type DesktopStatus,
  type StatusApi,
  type StatusKey,
  getCachedDesktopStatus,
  getConfirmedDesktopStatus,
  readDesktopStatus,
  subscribeDesktopStatus,
} from './desktop-status-cache';

type AnnouncingApi = Partial<Pick<DesktopApi, 'subscribeSettingsChanged' | 'sections'>>;

/** Runs `read` now and again on every settings announcement (the core's, and a setup-tool change) while `enabled`;
 *  enabling it again reads at once. With `onReconnect`, also whenever the core connection becomes ready again. */
export function useSettingsReread(
  api: AnnouncingApi | undefined,
  read: (signal?: AbortSignal) => void | Promise<unknown>,
  enabled = true,
  recoveryMs?: number,
  onReconnect = false
): void {
  const latest = useRef(read);
  latest.current = read;
  useEffect(() => {
    if (!enabled) return;
    const recovery =
      recoveryMs === undefined
        ? undefined
        : startSettingsReadRecovery((signal) => latest.current(signal), recoveryMs, true, true);
    const reread =
      recovery?.replace ??
      (() => {
        void latest.current();
      });
    if (!recovery) reread();
    const stopLink = recovery ? followSettingsReadConnection(api, recovery) : undefined;
    if (recovery) window.addEventListener('focus', reread);
    const stops = [
      api?.subscribeSettingsChanged?.(reread),
      subscribeSetupChanges(reread),
      onReconnect && !recovery
        ? api?.sections?.subscribe((push) => {
            if (push.kind === 'status' && push.status === 'ready') reread();
          })
        : undefined,
    ];
    return () => {
      for (const stop of stops) stop?.();
      stopLink?.();
      if (recovery) window.removeEventListener('focus', reread);
      recovery?.stop();
    };
  }, [api, enabled, recoveryMs, onReconnect]);
}

/** The value of a desktop status key (`null` while unknown), following its newest read or write: every mounted
 *  consumer of the same api and key shows the same answer. */
export function useDesktopStatus<K extends StatusKey>(
  api: (StatusApi & AnnouncingApi) | undefined,
  key: K,
  enabled = true,
  recoveryMs?: number
): DesktopStatus[K] | null {
  return useStatusValue(api, key, getCachedDesktopStatus, enabled, recoveryMs, false);
}

/** The value of a desktop status key the core confirmed (`null` until one is read), never a write still in flight;
 *  read again on every settings announcement and whenever the core connection becomes ready again. */
export function useConfirmedDesktopStatus<K extends StatusKey>(
  api: (StatusApi & AnnouncingApi) | undefined,
  key: K,
  enabled = true
): DesktopStatus[K] | null {
  return useStatusValue(api, key, getConfirmedDesktopStatus, enabled, undefined, true);
}

function useStatusValue<K extends StatusKey>(
  api: (StatusApi & AnnouncingApi) | undefined,
  key: K,
  current: (api: StatusApi | undefined, key: K) => DesktopStatus[K] | undefined,
  enabled: boolean,
  recoveryMs: number | undefined,
  onReconnect: boolean
): DesktopStatus[K] | null {
  const [value, setValue] = useState<DesktopStatus[K] | null>(() => current(api, key) ?? null);
  useEffect(() => {
    if (!api || !enabled) return;
    const known = current(api, key);
    if (known !== undefined) setValue(known);
    return subscribeDesktopStatus((changedKey, _next, _previous, changedApi) => {
      if (changedApi === api && changedKey === key) setValue(current(api, key) ?? null);
    });
  }, [api, key, enabled, current]);
  useSettingsReread(
    api,
    (signal) => readDesktopStatus(api, key, false, signal)?.catch(() => undefined),
    enabled && Boolean(api),
    recoveryMs,
    onReconnect
  );
  return value;
}

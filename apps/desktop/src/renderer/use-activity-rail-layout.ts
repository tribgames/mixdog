import { useCallback, useEffect, useRef, useState } from 'react';
import type { DesktopApi } from '../shared/contract';
import {
  activityRailPinsOf,
  normalizeActivityRailLayout,
  reconcileActivityRailLayout,
  replayActivityRailChange,
  type ActivityRailLayout,
  type ActivityRailState,
} from '../shared/activity-rail-layout';
import {
  DEFAULT_ACTIVITY_RAIL_PINS,
  normalizeActivityRailPins,
  readActivityRailPinsState,
} from '../shared/activity-rail-pins';
import { showErrorToast } from './desktop-toasts';
import { errorSummary } from './ErrorNotice';
import { isRemoteCallTimeoutError } from './remote-call-deadline';
import { isRemoteConnectionInterruptedError, REMOTE_CONNECTION_READY_EVENT } from './remote-connection-state';
import { t } from './i18n';

const STORAGE_KEY = 'mixdog.desktop.activity-rail-layout.v1';
/** Written up to 1.5.9: it paints the first boot after the update. */
const PINS_STORAGE_KEY = 'mixdog.desktop.activity-rail-pins.v1';
type RailApi = Pick<
  DesktopApi,
  | 'readActivityRailPins'
  | 'updateActivityRailPins'
  | 'subscribeActivityRailPins'
  | 'updateActivityRailLayout'
  | 'activityRailMovesAll'
>;

function readLocalLayout(): ActivityRailLayout {
  try {
    const stored = window.localStorage.getItem(STORAGE_KEY);
    if (stored) return normalizeActivityRailLayout(JSON.parse(stored));
    const pins = normalizeActivityRailPins(JSON.parse(window.localStorage.getItem(PINS_STORAGE_KEY) || 'null'));
    return reconcileActivityRailLayout(null, pins ?? DEFAULT_ACTIVITY_RAIL_PINS);
  } catch {
    return normalizeActivityRailLayout(null);
  }
}

function cacheLayout(layout: ActivityRailLayout): void {
  try {
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(layout));
  } catch (error) {
    console.warn('Could not cache the activity rail layout', error);
  }
}

function isRemoteConnectionLapse(error: unknown): boolean {
  return isRemoteConnectionInterruptedError(error) || isRemoteCallTimeoutError(error);
}

function reportSyncError(error: unknown): void {
  console.warn('Activity rail synchronization failed', error);
  // An interrupted or timed-out relay call has no useful message; the change may not have reached the host.
  const detail = isRemoteConnectionLapse(error) ? t('Check the connection, then try again.') : errorSummary(error);
  showErrorToast(`${t('Sidebar')}: ${detail}`, error, {
    scope: 'activity-rail-layout',
  });
}

const hostMovesAll = async (api: RailApi): Promise<boolean> =>
  Boolean(api.updateActivityRailLayout && (await api.activityRailMovesAll?.()));

/** A host that stores no rail yet. */
const UNSAVED: ActivityRailState = { pins: DEFAULT_ACTIVITY_RAIL_PINS, revision: 0 };
const layoutOf = (state: ActivityRailState): ActivityRailLayout =>
  reconcileActivityRailLayout(state.layout, state.pins);

/** The host owns the layout; localStorage only paints boot. */
export function useActivityRailLayout(api: RailApi | undefined = window.mixdogDesktop): {
  layout: ActivityRailLayout;
  saveLayout(next: ActivityRailLayout): void;
  resetLayout(): void;
  /** False when the connected host stores only the pins: the other items and the sections cannot change there. */
  movesAll: boolean;
} {
  const [layout, setLayout] = useState(readLocalLayout);
  const [movesAll, setMovesAll] = useState(() => !api || Boolean(api.updateActivityRailLayout));
  const initial = useRef(layout);
  const confirmed = useRef<ActivityRailState | null>(null);
  const pending = useRef(0);
  // Bumped by every local save and every received update; an absent read that
  // began before either is stale.
  const saves = useRef(0);
  const writes = useRef<Promise<void>>(Promise.resolve());
  const mounted = useRef(false);
  /** What is on the screen: a save is the change made to it. */
  const shown = useRef(layout);
  const show = useCallback((next: ActivityRailLayout) => {
    shown.current = next;
    setLayout(next);
    cacheLayout(next);
  }, []);
  const publishConfirmed = useCallback(() => {
    if (!mounted.current || pending.current > 0) return;
    show(confirmed.current ? layoutOf(confirmed.current) : initial.current);
  }, [show]);
  const receive = useCallback(
    (value: ActivityRailState) => {
      if (!readActivityRailPinsState(value)) return;
      saves.current += 1;
      if (value.revision <= (confirmed.current?.revision ?? 0)) return;
      confirmed.current = value;
      publishConfirmed();
    },
    [publishConfirmed]
  );

  useEffect(() => {
    mounted.current = true;
    if (!api) {
      // Standalone component previews have no host. Keep their local behavior.
      const stored = (event: StorageEvent) => {
        if (event.key !== STORAGE_KEY && event.key !== null) return;
        shown.current = readLocalLayout();
        setLayout(shown.current);
      };
      window.addEventListener('storage', stored);
      return () => {
        mounted.current = false;
        window.removeEventListener('storage', stored);
      };
    }
    let live = true;
    let readId = 0;
    const refresh = async () => {
      const id = ++readId;
      const startedAt = saves.current;
      try {
        const [state, all] = await Promise.all([api.readActivityRailPins(), hostMovesAll(api)]);
        if (!live || id !== readId) return;
        setMovesAll(all);
        // An absent answer cannot be ordered by revision, so a read that began
        // before a local save or a received update never overrides it.
        if (!state && pending.current === 0 && saves.current === startedAt) {
          confirmed.current = UNSAVED;
          publishConfirmed();
        }
        if (state) receive(state);
      } catch (error) {
        // A background read that lapsed with the connection is not the user's to
        // act on: the cached layout stays, and the read repeats on the next
        // connection-ready event (a timeout probes the leg and reconnects it).
        if (live && id === readId && !isRemoteConnectionLapse(error)) reportSyncError(error);
      }
    };
    const unsubscribe = api.subscribeActivityRailPins(receive);
    window.addEventListener(REMOTE_CONNECTION_READY_EVENT, refresh);
    void refresh();
    return () => {
      live = false;
      mounted.current = false;
      unsubscribe();
      window.removeEventListener(REMOTE_CONNECTION_READY_EVENT, refresh);
    };
  }, [api, receive, publishConfirmed]);

  const save = useCallback(
    (next: ActivityRailLayout, change: (current: ActivityRailLayout) => ActivityRailLayout) => {
      // What a host without the layout will answer: the pins on the places it has.
      show(movesAll ? next : reconcileActivityRailLayout(confirmed.current?.layout, activityRailPinsOf(next)));
      if (!api) return;
      pending.current += 1;
      saves.current += 1;
      // Serialize this client's writes; server revisions order all clients.
      writes.current = writes.current.then(async () => {
        try {
          const all = await hostMovesAll(api);
          if (!confirmed.current) {
            const state = await api.readActivityRailPins();
            if (state) receive(state);
            // Kept, so a failed write ends on it and not on the cached layout.
            confirmed.current ??= UNSAVED;
          }
          let from = confirmed.current;
          for (;;) {
            const target = change(layoutOf(from));
            if (!all || !api.updateActivityRailLayout) {
              receive(await api.updateActivityRailPins(activityRailPinsOf(target)));
              return;
            }
            const { saved, state } = await api.updateActivityRailLayout(target, from.revision);
            if (state) receive(state);
            if (saved) return;
            // Another client's change came first: this one is made again on it.
            if (!state) confirmed.current = UNSAVED;
            from = state ?? UNSAVED;
          }
        } catch (error) {
          if (mounted.current) reportSyncError(error);
        } finally {
          pending.current -= 1;
          publishConfirmed();
        }
      });
    },
    [api, movesAll, receive, publishConfirmed, show]
  );
  const saveLayout = useCallback(
    (value: ActivityRailLayout) => {
      const base = shown.current;
      const next = normalizeActivityRailLayout(value);
      save(next, (current) => replayActivityRailChange(base, next, current));
    },
    [save]
  );
  const resetLayout = useCallback(() => {
    const next = normalizeActivityRailLayout(null);
    save(next, () => next);
  }, [save]);
  return { layout, saveLayout, resetLayout, movesAll };
}

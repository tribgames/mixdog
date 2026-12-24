import { useEffect, useLayoutEffect, useMemo, useRef, useState, type RefObject } from 'react';
import type { DesktopSettingKey } from '../shared/contract-settings';
import { beginBootSurface, reportBootSurfaceReady } from './boot-metrics';
import { useBotOrder } from './bot-order-store';
import { REMOTE_CONNECTION_READY_EVENT } from './remote-connection-state';
import { usagePinRowHeight, usagePinVisibleCount } from './rail-usage-pin-room';
import { useUsageAccountPools } from './usage-account-pools';
import type { UsageApi, UsageDashboardSnapshot } from './usage-dashboard-store';
import {
  usagePinAccountEntries,
  usagePinEntries,
  usagePinEntriesWithRoster,
  usagePinRoster,
  usagePinRosterFromSetup,
  type UsagePinRosterEntry,
  type UsageRailBars,
  type UsageRailSlots,
} from './usage-pin-entries';
import { readGlobalCapabilities } from './global-capability-reads';
import { subscribeSetupChanges } from './setup-change-refresh';
import { useStoreWhile } from './use-store-while';

const USAGE_RAIL_PIN_KEY = 'mixdog.desktop.usage-rail-pin.v1';
const USAGE_RAIL_PREFS_KEY = 'mixdog.desktop.usage-rail-prefs.v2';
const USAGE_RAIL_PREFS_CHANGED = 'mixdog:usage-rail-prefs-changed';

// A stable empty list, so memoized rows do not change identity while unpinned.
const NO_ENTRIES: ReturnType<typeof usagePinEntries> = [];

/** `hidden`: the usage panel's rows the user unchecked (`usageRowKey`), kept on this device only. */
type RailPrefs = {
  pinned: boolean;
  bars: UsageRailBars;
  expanded: boolean;
  slots: UsageRailSlots;
  percent: boolean;
  hidden: string[];
};

export function readRailPrefs(): RailPrefs {
  try {
    const stored = JSON.parse(window.localStorage.getItem(USAGE_RAIL_PREFS_KEY) || 'null');
    return {
      pinned: typeof stored?.pinned === 'boolean' ? stored.pinned : true,
      bars: stored?.bars === 'short-long' ? 'short-long' : 'long',
      expanded: stored?.expanded === true,
      slots: stored?.slots === '3' || stored?.slots === 'all' ? stored.slots : '5',
      percent: stored?.percent === true,
      hidden: Array.isArray(stored?.hidden)
        ? stored.hidden.filter((key: unknown): key is string => typeof key === 'string')
        : [],
    };
  } catch {
    return { pinned: true, bars: 'long', expanded: false, slots: '5', percent: false, hidden: [] };
  }
}

const USAGE_RAIL_ROSTER_KEY = 'mixdog.desktop.usage-rail-roster.v1';

/** The providers the rail last drew; null before the first live quota result. */
function readRailRoster(): UsagePinRosterEntry[] | null {
  try {
    const stored = JSON.parse(window.localStorage.getItem(USAGE_RAIL_ROSTER_KEY) || 'null');
    if (!Array.isArray(stored)) return null;
    return stored
      .filter((entry) => typeof entry?.key === 'string')
      .map((entry): UsagePinRosterEntry => ({ key: entry.key, bars: entry.bars === 2 ? 2 : 1 }));
  } catch {
    return null;
  }
}

function railSlotsOf(settings: { usageRailSlotsAll?: unknown; usageRailSlotsThree?: unknown }) {
  if (settings.usageRailSlotsAll) return 'all';
  return settings.usageRailSlotsThree ? '3' : '5';
}

function saveSetting(key: DesktopSettingKey, value: boolean): void {
  void window.mixdogDesktop?.updateSetting?.(key, value)?.catch(() => {
    /* local state still applies */
  });
}

function writeRailRoster(roster: UsagePinRosterEntry[]): void {
  try {
    window.localStorage.setItem(USAGE_RAIL_ROSTER_KEY, JSON.stringify(roster));
  } catch {
    /* storage-less host */
  }
}

function writeRailPrefs(prefs: RailPrefs): void {
  try {
    window.localStorage.setItem(USAGE_RAIL_PREFS_KEY, JSON.stringify(prefs));
    window.dispatchEvent(new window.Event(USAGE_RAIL_PREFS_CHANGED));
  } catch {
    /* storage-less host */
  }
}

function subscribeRailPrefs(listener: () => void): () => void {
  window.addEventListener(USAGE_RAIL_PREFS_CHANGED, listener);
  return () => window.removeEventListener(USAGE_RAIL_PREFS_CHANGED, listener);
}

const hiddenRowsText = () => JSON.stringify(readRailPrefs().hidden);

/** The usage panel's rows the user unchecked (`usageRowKey`), live while `active`, for surfaces outside the rail. */
export function useHiddenUsageRows(active: boolean): ReadonlySet<string> {
  const text = useStoreWhile(active, subscribeRailPrefs, hiddenRowsText);
  return useMemo(() => new Set<string>(JSON.parse(text)), [text]);
}

type SidebarUsageModule = typeof import('./SidebarUsage');

// The usage flyout body is off the first screen until opened or warmed; the
// rail's pinned stack no longer depends on it.
let sidebarUsageModule: Promise<SidebarUsageModule> | null = null;
let resolvedSidebarUsageModule: SidebarUsageModule | null = null;
export function loadSidebarUsageModule(): Promise<SidebarUsageModule> {
  sidebarUsageModule ||= import('./SidebarUsage').then(
    (module) => {
      resolvedSidebarUsageModule = module;
      return module;
    },
    (error) => {
      sidebarUsageModule = null;
      throw error;
    }
  );
  return sidebarUsageModule;
}
/** The module once it has arrived, so a warm open renders it synchronously. */
export function loadedSidebarUsageModule(): SidebarUsageModule | null {
  return resolvedSidebarUsageModule;
}

/** The rail's pin, bar, account and slot choices: the last-known values paint first, the settings read stays authoritative, and a change is saved at once. */
function useRailPrefs(enabled: boolean) {
  const [initialPrefs] = useState(readRailPrefs);
  const [usagePinned, setUsagePinned] = useState(() => {
    try {
      window.localStorage.removeItem(USAGE_RAIL_PIN_KEY);
    } catch {
      /* storage-less host */
    }
    return initialPrefs.pinned;
  });
  const [railBars, setRailBarsState] = useState<UsageRailBars>(initialPrefs.bars);
  const [accountsExpanded, setAccountsExpandedState] = useState(initialPrefs.expanded);
  const [railSlots, setRailSlotsState] = useState<UsageRailSlots>(initialPrefs.slots);
  const [railPercent, setRailPercentState] = useState(initialPrefs.percent);
  const [hiddenUsageRows, setHiddenUsageRows] = useState(initialPrefs.hidden);
  useEffect(
    () =>
      writeRailPrefs({
        pinned: usagePinned,
        bars: railBars,
        expanded: accountsExpanded,
        slots: railSlots,
        percent: railPercent,
        hidden: hiddenUsageRows,
      }),
    [usagePinned, railBars, accountsExpanded, railSlots, railPercent, hiddenUsageRows]
  );
  const [settingsReady, setSettingsReady] = useState(false);
  const revision = useRef(0);
  useEffect(() => {
    if (!enabled) return;
    let live = true;
    const read = () => {
      const token = revision.current;
      void Promise.resolve()
        .then(() => window.mixdogDesktop?.readSettings?.())
        .then((settings) => {
          if (!live || token !== revision.current) return;
          if (typeof settings?.usageRailShortLong === 'boolean') {
            setRailBarsState(settings.usageRailShortLong ? 'short-long' : 'long');
          }
          if (typeof settings?.usagePinned === 'boolean') setUsagePinned(settings.usagePinned);
          if (typeof settings?.usageAccountsExpanded === 'boolean') {
            setAccountsExpandedState(settings.usageAccountsExpanded);
          }
          if (typeof settings?.usageRailPercent === 'boolean') setRailPercentState(settings.usageRailPercent);
          if (typeof settings?.usageRailSlotsAll === 'boolean' || typeof settings?.usageRailSlotsThree === 'boolean') {
            setRailSlotsState(railSlotsOf(settings));
          }
        })
        .catch(() => {
          /* keep the code default */
        })
        .finally(() => {
          if (live) setSettingsReady(true);
        });
    };
    read();
    const unsubscribe = subscribeSetupChanges(read);
    // Remote clients: a read made while the connection was down fails and
    // would keep the code default (pinned) over the user's real choice until
    // a reload.
    window.addEventListener(REMOTE_CONNECTION_READY_EVENT, read);
    return () => {
      live = false;
      unsubscribe();
      window.removeEventListener(REMOTE_CONNECTION_READY_EVENT, read);
    };
  }, [enabled]);

  // The latest pin value outside render, so the persistence side effects run
  // once per toggle instead of inside a (possibly re-invoked) state updater.
  const pinnedRef = useRef(usagePinned);
  pinnedRef.current = usagePinned;
  // A local choice outranks a settings read still on its way.
  const takeLocal = () => {
    revision.current += 1;
    setSettingsReady(true);
  };
  const toggleUsagePin = () => {
    takeLocal();
    const next = !pinnedRef.current;
    pinnedRef.current = next;
    setUsagePinned(next);
    saveSetting('usagePinned', next);
  };
  // The ring mode is persisted beside the pin choice and applies at once.
  const setRailBars = (next: UsageRailBars) => {
    takeLocal();
    setRailBarsState(next);
    saveSetting('usageRailShortLong', next === 'short-long');
  };
  const setAccountsExpanded = (next: boolean) => {
    takeLocal();
    setAccountsExpandedState(next);
    saveSetting('usageAccountsExpanded', next);
  };
  const setRailPercent = (next: boolean) => {
    takeLocal();
    setRailPercentState(next);
    saveSetting('usageRailPercent', next);
  };
  // Stored as two flags: 3 and All; neither means the default 5.
  const setRailSlots = (next: UsageRailSlots) => {
    takeLocal();
    setRailSlotsState(next);
    for (const [key, value] of [
      ['usageRailSlotsThree', next === '3'],
      ['usageRailSlotsAll', next === 'all'],
    ] as const) {
      saveSetting(key, value);
    }
  };
  const toggleUsageRow = (key: string) =>
    setHiddenUsageRows((current) =>
      current.includes(key) ? current.filter((hidden) => hidden !== key) : [...current, key]
    );
  return {
    usagePinned,
    toggleUsagePin,
    railBars,
    setRailBars,
    accountsExpanded,
    setAccountsExpanded,
    railSlots,
    setRailSlots,
    railPercent,
    setRailPercent,
    hiddenUsageRows,
    toggleUsageRow,
    settingsReady,
  };
}

/** Keep pin restoration and its measured first frame in one owner. */
export function useUsageRailPin(
  snapshot: UsageDashboardSnapshot,
  refs: {
    rail: RefObject<HTMLElement | null>;
    nav: RefObject<HTMLElement | null>;
    settings: RefObject<HTMLElement | null>;
  },
  enabled: boolean,
  /** Height of rail cells below the destinations besides Settings (the update slot). */
  extraHeight = 0,
  api?: UsageApi
) {
  const {
    usagePinned,
    toggleUsagePin,
    railBars,
    setRailBars,
    accountsExpanded,
    setAccountsExpanded,
    railSlots,
    setRailSlots,
    railPercent,
    setRailPercent,
    hiddenUsageRows,
    toggleUsageRow,
    settingsReady,
  } = useRailPrefs(enabled);
  const dashboardEntries = useMemo(() => usagePinEntries(snapshot.dashboard, railBars), [snapshot.dashboard, railBars]);
  const real = usagePinned ? dashboardEntries : NO_ENTRIES;
  const [remembered, setRemembered] = useState(readRailRoster);
  const [setupRoster, setSetupRoster] = useState<UsagePinRosterEntry[] | null>(null);
  // Placeholder rows for a pinned stack with no cached or remembered rows of its own.
  const rosterWanted = enabled && usagePinned && !remembered && dashboardEntries.length === 0;
  useEffect(() => {
    if (!rosterWanted) return;
    let live = true;
    void readGlobalCapabilities(window.mixdogDesktop, [{ capability: 'getProviderSetup', args: [] }]).then(
      ([setup]) => {
        if (live) setSetupRoster(usagePinRosterFromSetup(setup));
      },
      () => {
        // The quota result alone decides the rows.
        if (live) setSetupRoster([]);
      }
    );
    return () => {
      live = false;
    };
  }, [rosterWanted]);
  const liveResult = snapshot.status === 'ready';
  const providerOrder = useBotOrder();
  const providerRows = useMemo(() => {
    if (!usagePinned) return NO_ENTRIES;
    const roster = liveResult ? [] : (remembered ?? setupRoster ?? []);
    return usagePinEntriesWithRoster(real, roster, railBars, providerOrder);
  }, [usagePinned, real, liveResult, remembered, setupRoster, railBars, providerOrder]);
  const expanding = usagePinned && accountsExpanded;
  const accountPools = useUsageAccountPools(
    api,
    // In the fixed order: a new one would read every roster again.
    real.map((entry) => entry.provider),
    expanding
  );
  const wanted = useMemo(
    () => (expanding ? usagePinAccountEntries(providerRows, accountPools, railBars) : providerRows),
    [expanding, providerRows, accountPools, railBars]
  );
  // The slot limit only applies once accounts got slots of their own.
  const slotLimit =
    wanted.some((entry) => entry.accountIndex !== undefined) && railSlots !== 'all'
      ? Number(railSlots)
      : Number.POSITIVE_INFINITY;
  const drawnRoster = useMemo(() => usagePinRoster(dashboardEntries), [dashboardEntries]);
  const drawnSignature = JSON.stringify(drawnRoster);
  // biome-ignore lint/correctness/useExhaustiveDependencies: drawnSignature is the stable form of drawnRoster
  useEffect(() => {
    if (!liveResult) return;
    writeRailRoster(drawnRoster);
    setRemembered(drawnRoster);
  }, [liveResult, drawnSignature]);
  // How many slots the rail has room for (unmeasured: all of them).
  const [pinRoom, setPinRoom] = useState(Number.POSITIVE_INFINITY);
  const [scrollStart, setScrollStart] = useState(0);
  const { rail, nav, settings } = refs;
  const rowHeight = usagePinRowHeight(railPercent, railBars === 'short-long');
  useLayoutEffect(() => {
    const element = rail.current;
    if (!element || wanted.length === 0) return;
    const measure = () =>
      setPinRoom(
        usagePinVisibleCount({
          railHeight: element.clientHeight,
          navHeight: nav.current?.scrollHeight ?? 0,
          settingsHeight: (settings.current?.offsetHeight ?? 0) + extraHeight,
          total: wanted.length,
          limit: slotLimit,
          rowHeight,
        })
      );
    // Measure before paint, not after a provisional tall stack was visible.
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, [nav, rail, settings, wanted.length, extraHeight, slotLimit, rowHeight]);
  // Without accounts expanded the stack is all or nothing, as before; with a
  // slot limit it shows a window of slots that the chevrons and wheel move.
  const room = Math.min(wanted.length, slotLimit, pinRoom);
  const hasAccountSlots = wanted.some((entry) => entry.accountIndex !== undefined);
  const visibleCount = hasAccountSlots || room === wanted.length ? room : 0;
  const start = Math.max(0, Math.min(scrollStart, wanted.length - visibleCount));
  const usagePinScroll = {
    hasPrev: visibleCount > 0 && start > 0,
    hasNext: visibleCount > 0 && start + visibleCount < wanted.length,
    // Functional, so several notches landing in one render each count.
    step: (direction: 1 | -1) =>
      setScrollStart((current) =>
        Math.max(0, Math.min(Math.min(current, wanted.length - visibleCount) + direction, wanted.length - visibleCount))
      ),
  };
  // A pinned stack with nothing to draw yet waits for its roster read, or for a live read once one is under way; the
  // live read itself starts only after the restored conversation is shown (ActivityRail).
  const rosterUnknown = remembered === null && setupRoster === null;
  const loading =
    enabled &&
    wanted.length === 0 &&
    (!settingsReady ||
      (usagePinned && (snapshot.status === 'loading' || (snapshot.status === 'idle' && rosterUnknown))));
  if (enabled) beginBootSurface('usage-controls', 'pin');
  useEffect(() => {
    if (enabled && !loading) reportBootSurfaceReady('usage-controls', 'pin');
  }, [enabled, loading]);
  return {
    usagePinned,
    toggleUsagePin,
    railBars,
    setRailBars,
    accountsExpanded,
    setAccountsExpanded,
    railSlots,
    setRailSlots,
    railPercent,
    setRailPercent,
    hiddenUsageRows,
    toggleUsageRow,
    loading,
    usagePinRows: wanted.slice(start, start + visibleCount),
    usagePinScroll,
  };
}

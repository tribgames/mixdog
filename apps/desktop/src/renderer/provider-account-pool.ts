import { useCallback, useEffect, useRef, useState } from 'react';
import type { DesktopCapability } from '../shared/contract';
import { caughtNotice, type ScreenNotice, WordedError } from './ErrorNotice';
import { t } from './i18n';
import { record } from './record-utils';
import {
  applyAccountUsageWindows,
  refreshUsageDashboard,
  refreshUsageDashboardAfterAuth,
  subscribeUsageDashboard,
  type UsageApi,
} from './usage-dashboard-store';
import { PROVIDER_ACCOUNTS_CHANGED, readAll as readAllUsageAccountPools } from './usage-account-pools';
import { invalidateSidebarReferenceForMutation } from './sidebar-reference-cache';
import { invokeOrHeld } from './section-capabilities';
import { windowSectionStore } from './section-store';
import { registerIdleReclaim } from './idle-reclaim';

export type ProviderAccount = {
  id: string;
  label: string;
  authenticated: boolean;
  reauthRequired: boolean;
  /** Provider-side identity (email / account id) when the token exposes one. */
  identity?: string;
  /** Sign-in email of the real account, when the provider exposes one. */
  email?: string;
  plan?: string;
  blockedUntil?: number;
  usage?: { windows?: UsageWindow[]; checkedAt?: number } | null;
  /** The limit holding the account: account-wide, or only one model family's
   *  meter ("7D Fable") while other models still run. */
  limit?: { scope: 'account' } | { scope: 'model'; families: string[] } | null;
  /** The most of each window the account may use (10–90), or none. */
  usageCap?: number | null;
  /** The cap holds the account, not a limit of the provider's own. */
  capReached?: boolean;
};
export type UsageWindow = { label?: string; group?: string; usedPct: number | null; resetAt?: number | null };
export type AccountPolicy = 'manual' | 'limit' | 'headroom';
/** `auto` predates `policy`; a roster without `policy` maps auto off → manual. */
export type Pool = { accounts: ProviderAccount[]; selectedId: string | null; auto: boolean; policy?: AccountPolicy };
export type ProviderAccountPool = Pool;

/** Where a roster that is no provider's comes from (an external agent's own sign-in): read in place of
 *  `getProviderAccounts`, changed in place of `updateProviderAccounts`. */
export interface ProviderAccountSource {
  read(): Promise<Pool>;
  update(change: Record<string, unknown>): Promise<Pool>;
}

export const poolPolicy = (pool: Pool): AccountPolicy => pool.policy ?? (pool.auto === false ? 'manual' : 'limit');
const USAGE_ROWS_KEY = 'mixdog.providerAccountUsageRows';
const USAGE_ROWS_FALLBACK = 2;
const USAGE_ROWS_LIMIT = 64;
/** Providers (or accounts) each module cache below keeps, least recently stored going first. */
const POOL_CACHE_LIMIT = 32;
/** Mounted rosters by provider: neither the cap nor an idle window drops what one of them shows. */
const mountedPools = new Map<string, number>();
function rememberBounded<V>(
  map: Map<string, V>,
  key: string,
  value: V,
  kept: (key: string) => boolean = () => false
): void {
  map.delete(key);
  map.set(key, value);
  for (const stale of map.keys()) {
    if (map.size <= POOL_CACHE_LIMIT) return;
    if (!kept(stale)) map.delete(stale);
  }
}
const rememberedUsage = new Map<string, { windows: UsageWindow[]; checkedAt?: number }>();
let rememberedRows: Record<string, number> | null = null;
// An account id is unique within its provider only: every provider's own sign-in is `default`.
const usageKey = (provider: string, id: string) => `${provider}\u0001${id}`;
const usageProvider = (key: string) => key.slice(0, key.indexOf('\u0001'));

/** An account gone from its provider's answer (disconnected) leaves no meters to repaint. */
function forgetDepartedUsage(provider: string, accounts: ProviderAccount[]): void {
  const prefix = usageKey(provider, '');
  const kept = new Set(accounts.map((account) => usageKey(provider, account.id)));
  for (const key of rememberedUsage.keys()) {
    if (key.startsWith(prefix) && !kept.has(key)) rememberedUsage.delete(key);
  }
}

function usageRowCounts(): Record<string, number> {
  if (rememberedRows) return rememberedRows;
  try {
    rememberedRows = record(JSON.parse(window.localStorage.getItem(USAGE_ROWS_KEY) || '{}')) as Record<string, number>;
  } catch {
    rememberedRows = {};
  }
  return rememberedRows;
}

export function resolveAccountUsage(
  provider: string,
  account: ProviderAccount
): {
  windows: UsageWindow[];
  checkedAt?: number;
  rows: number;
} {
  const counts = usageRowCounts();
  const key = usageKey(provider, account.id);
  const own = account.usage?.windows ?? [];
  if (own.length > 0) {
    // The roster drawing this row counts as mounted only after its first commit.
    rememberBounded(rememberedUsage, key, { windows: own, checkedAt: account.usage?.checkedAt }, (stale) => {
      const owner = usageProvider(stale);
      return owner === provider || mountedPools.has(owner);
    });
    if (counts[key] !== own.length) {
      // Most recent last; only the newest accounts are kept.
      delete counts[key];
      counts[key] = own.length;
      for (const stale of Object.keys(counts).slice(0, -USAGE_ROWS_LIMIT)) delete counts[stale];
      try {
        window.localStorage.setItem(USAGE_ROWS_KEY, JSON.stringify(counts));
      } catch {
        /* the reservation is a layout hint only */
      }
    }
    return { windows: own, checkedAt: account.usage?.checkedAt, rows: own.length };
  }
  // A reading without windows is the core's answer, not one still on its way: what an earlier reading showed is
  // gone. Only an account with no reading (`usage` null, its read still running) keeps its last meters.
  if (account.usage) rememberedUsage.delete(key);
  const known = account.reauthRequired || account.usage ? undefined : rememberedUsage.get(key);
  if (known) return { ...known, rows: known.windows.length };
  return { windows: [], rows: account.reauthRequired ? 1 : Math.max(1, counts[key] || USAGE_ROWS_FALLBACK) };
}

// Last roster per provider. The rail picker remounts on every open; seeding
// from here paints instantly and the fresh read merely revalidates.
const lastPools = new Map<string, Pool>();
const poolListeners = new Set<() => void>();
const storePool = (provider: string, pool: Pool) => {
  rememberBounded(lastPools, provider, pool);
  forgetDepartedUsage(provider, pool.accounts);
  for (const listener of poolListeners) listener();
};

/** The providers (of `providers`) whose cached roster is known to hold no
 *  account. Follows roster changes: an account added or removed moves a
 *  provider between the connected and the empty group. */
export function useProvidersWithoutAccounts(api: UsageApi | undefined, providers: string[]): Set<string> {
  const [, setTick] = useState(0);
  const key = providers.join('|');
  const empty = new Set(providers.filter((provider) => lastPools.get(provider)?.accounts.length === 0));
  // biome-ignore lint/correctness/useExhaustiveDependencies: key is providers' identity.
  useEffect(() => {
    const rerender = () => setTick((tick) => tick + 1);
    poolListeners.add(rerender);
    // An empty provider draws no list of its own, so nothing else re-reads it.
    const reread = () =>
      void preloadProviderAccounts(
        api,
        providers.filter((provider) => lastPools.get(provider)?.accounts.length === 0)
      );
    window.addEventListener(PROVIDER_ACCOUNTS_CHANGED, reread);
    // A sign-in from another window reaches this one only as the core's roster push.
    const stopPushes = windowSectionStore()?.subscribe('providerAccounts', reread);
    // Accounts may have changed while this page was not mounted.
    reread();
    return () => {
      poolListeners.delete(rerender);
      window.removeEventListener(PROVIDER_ACCOUNTS_CHANGED, reread);
      stopPushes?.();
    };
  }, [api, key]);
  return empty;
}
// Bumped by every list-adopted roster (read or mutation result): a preload
// started before it is stale and must not overwrite the newer roster.
// One counter for every provider: a provider evicted and stamped again never
// reuses a stamp a read still in flight holds.
let poolGeneration = 0;
const poolGenerations = new Map<string, number>();
const bumpPoolGeneration = (provider: string): number => {
  poolGeneration += 1;
  rememberBounded(poolGenerations, provider, poolGeneration);
  return poolGeneration;
};

const poolPreloads = new Map<string, Promise<void>>();

registerIdleReclaim(() => {
  if (mountedPools.size > 0 || poolListeners.size > 0 || poolPreloads.size > 0) return;
  rememberedUsage.clear();
  lastPools.clear();
  poolGenerations.clear();
});

/** Settings open: seed the rosters so the Providers page paints complete cards
 *  on its first visit instead of growing under the rows below. */
export function preloadProviderAccounts(api: UsageApi | undefined, providers: string[]): Promise<unknown> {
  const invokeCapability = api?.invokeCapability;
  if (!invokeCapability) return Promise.resolve();
  return Promise.all(
    providers.map((provider) => {
      // Callers share one read per provider: a second read would bump the
      // generation and discard the first's roster while the first caller
      // already counts it as landed.
      const running = poolPreloads.get(provider);
      if (running) return running;
      const generation = bumpPoolGeneration(provider);
      const read = invokeOrHeld(api, { capability: 'getProviderAccounts', args: [provider] })
        .then((response) => {
          const result = record(response?.value);
          if (!Array.isArray(result.accounts)) return;
          // A roster adopted since this read began is newer; with none cached
          // yet, this read is still the best there is.
          if (poolGenerations.get(provider) !== generation && lastPools.has(provider)) return;
          storePool(provider, result as unknown as Pool);
        })
        .catch(() => undefined)
        .finally(() => poolPreloads.delete(provider));
      poolPreloads.set(provider, read);
      return read;
    })
  );
}

/** True once every provider's roster is cached; reads the missing ones first.
 *  A page that draws its rosters only after this paints no list that grows. */
export function useProviderPoolsReady(api: UsageApi | undefined, providers: string[]): boolean {
  const key = providers.join('|');
  // The key the reads settled for: the provider set changes once the setup lands.
  const [settledKey, setSettledKey] = useState<string | null>(null);
  const cached = providers.every((provider) => lastPools.has(provider));
  // biome-ignore lint/correctness/useExhaustiveDependencies: key is providers' identity.
  useEffect(() => {
    if (cached) return undefined;
    let live = true;
    void preloadProviderAccounts(
      api,
      providers.filter((provider) => !lastPools.has(provider))
    ).then(() => {
      if (live) setSettledKey(key);
    });
    return () => {
      live = false;
    };
  }, [api, key, cached]);
  return cached || settledKey === key;
}

/** The account roster of one provider: its load, its mutations and the usage
 *  re-measure, with the shared pool cache kept in step. */
export function useProviderAccountPool(
  api: UsageApi | undefined,
  provider: string,
  onChange?: () => void,
  source?: ProviderAccountSource
) {
  const [pool, setPoolState] = useState<Pool | null>(() => lastPools.get(provider) ?? null);
  const setPool = useCallback(
    (next: Pool) => {
      bumpPoolGeneration(provider);
      storePool(provider, next);
      setPoolState(next);
    },
    [provider]
  );
  const [pending, setPending] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [error, setError] = useState<ScreenNotice>('');
  const generation = useRef(0);
  const mutating = useRef(false);
  const invoke = useCallback(
    async (capability: DesktopCapability, args: unknown[]) => {
      if (source) {
        return capability === 'getProviderAccounts' ? source.read() : source.update(record(args[1]));
      }
      if (!api?.invokeCapability) throw new WordedError(t('Account controls are unavailable.'));
      const response = await invokeOrHeld(api, { capability, args });
      const result = record(response?.value);
      if (!Array.isArray(result.accounts)) throw new WordedError(t('Account list could not be loaded.'));
      return result as unknown as Pool;
    },
    [api, source]
  );
  const load = useCallback(async () => {
    const stamp = ++generation.current;
    try {
      const result = await invoke('getProviderAccounts', [provider]);
      if (generation.current === stamp) {
        setPool(result);
        setError('');
      }
    } catch (cause) {
      if (generation.current === stamp) setError(caughtNotice(cause));
    }
  }, [invoke, provider, setPool]);
  useEffect(() => {
    mountedPools.set(provider, (mountedPools.get(provider) ?? 0) + 1);
    void load();
    const changed = () => void load();
    window.addEventListener(PROVIDER_ACCOUNTS_CHANGED, changed);
    const unsubscribe = subscribeUsageDashboard(changed);
    return () => {
      const mounted = (mountedPools.get(provider) ?? 0) - 1;
      if (mounted > 0) mountedPools.set(provider, mounted);
      else mountedPools.delete(provider);
      generation.current += 1;
      unsubscribe();
      window.removeEventListener(PROVIDER_ACCOUNTS_CHANGED, changed);
    };
  }, [load, provider]);

  const change = async (value: Record<string, unknown>) => {
    if (mutating.current) return;
    mutating.current = true;
    generation.current += 1;
    setPending(true);
    setError('');
    try {
      const next = await invoke('updateProviderAccounts', [provider, value]);
      // This list calls the capability directly, outside the settings runner,
      // so it owns the provider-cache invalidation an account change implies.
      invalidateSidebarReferenceForMutation('updateProviderAccounts');
      setPool(next);
      window.dispatchEvent(new window.Event(PROVIDER_ACCOUNTS_CHANGED));
      if (value.selectedId !== undefined) {
        // Replace the old account's quota with the chosen account's own last
        // known windows, or a loading placeholder when none are known. Confirm
        // with a refresh that cannot adopt the previous account's request.
        applyAccountUsageWindows(provider, next.accounts.find((row) => row.id === next.selectedId)?.usage?.windows);
        void refreshUsageDashboardAfterAuth(api, [provider]);
      } else {
        // Order / switching policy / rename change no quota: revalidate only when the
        // shared snapshot is already stale.
        void refreshUsageDashboard(api);
      }
      onChange?.();
    } catch (cause) {
      setError(caughtNotice(cause));
    } finally {
      mutating.current = false;
      setPending(false);
    }
  };
  // Re-measures every account's quota; the roster itself is unchanged.
  const refreshUsage = async () => {
    if (refreshing) return;
    const stamp = ++generation.current;
    setRefreshing(true);
    setError('');
    try {
      const next = await invoke('updateProviderAccounts', [provider, { refreshUsage: true }]);
      if (generation.current !== stamp) return;
      setPool(next);
      // Every account was re-measured: the sidebar and rail rosters follow.
      readAllUsageAccountPools();
      // The selection is unchanged, so the sidebar keeps its metadata (credits,
      // reset credits) and the shared dashboard re-measures to settle `checking`.
      void refreshUsageDashboard(api, { force: true, providers: [provider] });
    } catch (cause) {
      if (generation.current === stamp) setError(caughtNotice(cause));
    } finally {
      setRefreshing(false);
    }
  };
  return { pool, pending, refreshing, error, change, refreshUsage };
}

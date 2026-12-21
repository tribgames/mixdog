import { useEffect, useSyncExternalStore } from 'react';
import type { DesktopModelOption } from '../shared/contract';
import { catalogStorageScope } from './catalog-storage-scope';
import { isDesktopProvidersUnavailableError, useDesktopProvidersRetry } from './desktop-provider-retry';
import {
  SHARED_MODEL_CATALOG_MAX_AGE_MS,
  cachedModelCatalogUpdatedAt,
  invalidateSharedModelCatalogRequest,
  readCachedModelCatalog,
  providerSetupStillCurrent,
  readProviderSetup,
  requestModelCatalog,
  revalidateSharedModelCatalog,
  subscribeModelCatalogInvalidation,
} from './model-catalog-cache';
import { t } from './i18n';
import { record } from './record-utils';
import { type SectionStore, subscribeSectionChanges, windowSectionStore } from './section-store';
import { afterStartupReads } from './startup-reads';

/** The settings value's `acpAgents` last seen by any picker of this window. */
let heldAcpAgents: string | undefined;

/** An external agent's entries come and go with its readiness, and the core announces that only in the
 *  settings value: a change there has the catalog read again. */
function followAcpAgents(store: SectionStore): void {
  const value = store.get('toolModules', null)?.value;
  if (value === undefined) return;
  const next = JSON.stringify(record(value).acpAgents ?? null);
  if (heldAcpAgents !== undefined && next !== heldAcpAgents) invalidateSharedModelCatalogRequest();
  heldAcpAgents = next;
}

type CatalogState = {
  models: DesktopModelOption[];
  providerSetup: unknown;
  catalogError: string;
  providerSetupError: string;
  /** A server window whose desktop proxy is away retries on the shared cadence. */
  desktopProvidersAway: boolean;
  catalogLoaded: boolean;
  startupCatalogSettled: boolean;
  /** The live catalog has answered (or failed); the cached seed does not count. */
  liveCatalogSettled: boolean;
  catalogRefreshing: boolean;
};

/** The window's one provider model catalog, for the desktop API and storage scope it was read through: every route
 *  control and every reader of a conversation's route sees the same rows, so a refresh one of them asks for reaches
 *  all. Provider setup is read as soon as a reader mounts; the catalog, the cached one included, only once a reader
 *  asks for the whole list (`loadCatalog`). */
type CatalogStore = {
  api: unknown;
  scope: string;
  state: CatalogState;
  inFlight: Promise<void> | null;
  requested: boolean;
  setupRequested: boolean;
  /** Counts the setup reads followed, and names the latest of them whose answer was taken: an answer is taken unless a
   *  read followed after it has already answered. */
  setupReads: number;
  setupTaken: number;
};

let catalogStore: CatalogStore | null = null;
const catalogListeners = new Set<() => void>();

function currentCatalogStore(): CatalogStore {
  const api = typeof window === 'undefined' ? undefined : window.mixdogDesktop;
  const scope = catalogStorageScope();
  if (catalogStore && catalogStore.api === api && catalogStore.scope === scope) return catalogStore;
  catalogStore = {
    api,
    scope,
    inFlight: null,
    requested: false,
    setupRequested: false,
    setupReads: 0,
    setupTaken: 0,
    state: {
      models: [],
      providerSetup: null,
      catalogError: '',
      providerSetupError: '',
      desktopProvidersAway: false,
      catalogLoaded: false,
      startupCatalogSettled: false,
      liveCatalogSettled: false,
      catalogRefreshing: false,
    },
  };
  return catalogStore;
}

const catalogSnapshot = () => currentCatalogStore().state;

function subscribeCatalog(listener: () => void): () => void {
  catalogListeners.add(listener);
  return () => {
    catalogListeners.delete(listener);
    // Read by no one, it is let go: the next reader starts again from the cached catalog.
    if (catalogListeners.size === 0) catalogStore = null;
  };
}

/** Changes `target`'s state; a store a newer connection replaced takes nothing. */
function updateCatalog(target: CatalogStore, change: (state: CatalogState) => Partial<CatalogState>): void {
  if (catalogStore !== target) return;
  target.state = { ...target.state, ...change(target.state) };
  for (const listener of [...catalogListeners]) listener();
}

function setCatalogModels(next: DesktopModelOption[] | ((current: DesktopModelOption[]) => DesktopModelOption[])) {
  updateCatalog(currentCatalogStore(), (state) => ({
    models: typeof next === 'function' ? next(state.models) : next,
  }));
}

function setCatalogProviderSetup(next: unknown | ((current: unknown) => unknown)) {
  updateCatalog(currentCatalogStore(), (state) => ({
    providerSetup: typeof next === 'function' ? (next as (current: unknown) => unknown)(state.providerSetup) : next,
  }));
}

/** Takes the answer of a setup read into `target` as soon as it lands, unless a read followed after it has already
 *  answered or `isCurrent` no longer holds. */
function followSetupRead(target: CatalogStore, read: Promise<unknown>, isCurrent: () => boolean): Promise<void> {
  const sequence = ++target.setupReads;
  const current = () => isCurrent() && sequence > target.setupTaken;
  return read.then(
    (setup) => {
      if (!current()) return;
      target.setupTaken = sequence;
      updateCatalog(target, () => ({ providerSetup: setup, providerSetupError: '' }));
    },
    (reason) => {
      if (!current()) return;
      target.setupTaken = sequence;
      console.warn('[model-catalog] provider setup refresh failed', reason);
      updateCatalog(target, () => ({
        providerSetupError: 'unavailable',
        desktopProvidersAway: isDesktopProvidersUnavailableError(reason),
      }));
    }
  );
}

/** Provider setup, read once per catalog store when its first reader mounts, as the boot always did: the picker's
 *  first open filters with it. A catalog read carries its own setup read. */
function loadProviderSetup(): void {
  const target = currentCatalogStore();
  const api = window.mixdogDesktop;
  if (target.setupRequested || !api) return;
  target.setupRequested = true;
  void followSetupRead(target, readProviderSetup(api), providerSetupStillCurrent());
}

function loadCatalog(force = false): Promise<void> {
  const target = currentCatalogStore();
  if (!force && target.inFlight) return target.inFlight;
  if (!target.requested) {
    target.requested = true;
    // Seeded from the cached catalog, which the read below then replaces.
    const cached = readCachedModelCatalog();
    if (cached.models.length > 0) {
      updateCatalog(target, () => ({ models: cached.models, catalogLoaded: true, startupCatalogSettled: true }));
    }
  }
  const api = window.mixdogDesktop;
  if (!api?.listProviderModels) {
    updateCatalog(target, () => ({ catalogLoaded: true, startupCatalogSettled: true, liveCatalogSettled: true }));
    return Promise.resolve();
  }
  const update = (change: (state: CatalogState) => Partial<CatalogState>) => updateCatalog(target, change);
  const request = (async () => {
    update(() => ({
      catalogRefreshing: true,
      catalogError: '',
      providerSetupError: '',
      desktopProvidersAway: false,
    }));
    const shared = requestModelCatalog(api);
    let fullApplied = false;
    target.setupRequested = true;
    const setupRequest = followSetupRead(target, shared.setup, shared.isCurrent);
    const fullRequest = shared.full
      .then((full) => {
        if (!shared.isCurrent() || !Array.isArray(full)) return;
        fullApplied = true;
        // An empty answer is a retryable boot miss: keep the list on screen
        // until the retry brings a real one.
        update((state) => ({
          models: full.length === 0 && state.models.length > 0 ? state.models : full,
          catalogError: '',
        }));
      })
      .catch((reason) => {
        if (!shared.isCurrent()) return;
        // The quick or persisted catalog stays usable. A background refresh
        // failure must not become a boot-time error surface.
        console.warn('[model-catalog] full catalog refresh failed', reason);
      })
      .finally(() => {
        if (!shared.isCurrent()) return;
        update(() => ({ catalogRefreshing: false, startupCatalogSettled: true, liveCatalogSettled: true }));
      });
    try {
      const quick = await shared.quick;
      // A reused shared request may already have resolved both answers.
      // Its thin quick rows must not overwrite the full catalog above.
      if (shared.isCurrent() && !fullApplied && Array.isArray(quick) && quick.length > 0) {
        update((state) => {
          const merged = new Map(state.models.map((option) => [`${option.provider}:${option.model}`, option]));
          for (const option of quick) {
            merged.set(`${option.provider}:${option.model}`, option);
          }
          return { models: [...merged.values()] };
        });
      }
    } catch (reason) {
      if (!shared.isCurrent()) return;
      console.warn('[model-catalog] quick catalog refresh failed', reason);
      update(() => ({
        catalogError: reason instanceof Error ? reason.message : String(reason || t('Model catalog failed.')),
      }));
    } finally {
      if (shared.isCurrent()) update(() => ({ catalogLoaded: true }));
    }
    void Promise.allSettled([fullRequest, setupRequest]);
  })().finally(() => {
    if (target.inFlight === request) target.inFlight = null;
  });
  target.inFlight = request;
  return request;
}

/** The provider model catalog and setup a route control shows: the window's one catalog. Setup is read when the first
 *  reader mounts. A reader with `load` set (the model picker, a route the cached catalog cannot name) reads the catalog
 *  at once; every mounted reader — the route it shows comes from the catalog — has it read again every day and whenever
 *  the shared request is invalidated. */
export function useProviderModelCatalog({ load = true }: { load?: boolean } = {}) {
  const state = useSyncExternalStore(subscribeCatalog, catalogSnapshot, catalogSnapshot);

  useEffect(() => {
    let cancelled = false;
    let refreshTimer: number | null = null;
    const scheduleRefresh = (delay: number) => {
      if (cancelled) return;
      refreshTimer = window.setTimeout(async () => {
        await loadCatalog();
        scheduleRefresh(SHARED_MODEL_CATALOG_MAX_AGE_MS);
      }, delay);
    };
    let cancelStartup = () => {};
    if (load) {
      void loadCatalog().then(() => scheduleRefresh(SHARED_MODEL_CATALOG_MAX_AGE_MS));
    } else {
      loadProviderSetup();
      // A reader of the cached route reads again when the cached catalog comes of age, never before the restored
      // conversation is shown.
      cancelStartup = afterStartupReads(() =>
        scheduleRefresh(Math.max(0, cachedModelCatalogUpdatedAt() + SHARED_MODEL_CATALOG_MAX_AGE_MS - Date.now()))
      );
    }
    return () => {
      cancelled = true;
      cancelStartup();
      if (refreshTimer !== null) window.clearTimeout(refreshTimer);
    };
    // One request and one 24h timer per reader. The module-level
    // request and daemon catalog epoch deduplicate panes and sessions.
  }, [load]);

  useEffect(() => subscribeModelCatalogInvalidation(() => void loadCatalog(true)), []);

  useEffect(() => {
    const store = windowSectionStore();
    if (!store) return;
    const follow = () => followAcpAgents(store);
    follow();
    const stopFollowing = store.subscribe('toolModules', follow);
    // The core pushes its rows when a provider's listing changed them (a model released since the catalog was read).
    const stopCatalog = subscribeSectionChanges(store, 'modelCatalog', revalidateSharedModelCatalog);
    return () => {
      stopFollowing();
      stopCatalog();
    };
  }, []);

  useDesktopProvidersRetry(state.desktopProvidersAway, invalidateSharedModelCatalogRequest);

  return {
    models: state.models,
    setModels: setCatalogModels,
    providerSetup: state.providerSetup,
    setProviderSetup: setCatalogProviderSetup,
    catalogError: state.catalogError,
    providerSetupError: state.providerSetupError,
    catalogLoaded: state.catalogLoaded,
    startupCatalogSettled: state.startupCatalogSettled,
    liveCatalogSettled: state.liveCatalogSettled,
    catalogRefreshing: state.catalogRefreshing,
    loadCatalog,
  };
}

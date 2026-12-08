import type { DesktopApi, DesktopModelOption } from '../shared/contract';
import { agentRouteFields, normalizedProviderModels } from '../shared/desktop-transcript-limits';
import { catalogStorageKey, catalogStorageScope } from './catalog-storage-scope';
import { isSshConnectionWindow } from './desktop-connection';
import { requireDesktopProviders } from './desktop-provider-retry';
import { record, recordOrNull, rows } from './record-utils';
import { readResolvedEffort } from './model-route-utils';
import { readEffortAuto } from './route-auto-effort';
import { invokeOrHeld } from './section-capabilities';

const MODEL_CATALOG_STORAGE_KEY = 'mixdog.desktop-model-catalog.v2';
const MODEL_CATALOG_LIMIT = 1_000;

interface CachedModelCatalog {
  models: DesktopModelOption[];
  updatedAt: number;
}

function effortOptions(value: unknown): DesktopModelOption['effortOptions'] {
  return rows(value).flatMap((option) => {
    const optionValue = String(option.value || '').trim();
    const label = String(option.label || '').trim();
    return optionValue && label ? [{ value: optionValue, label }] : [];
  });
}

function stringRecord(value: unknown): Record<string, string> {
  return Object.fromEntries(
    Object.entries(record(value)).flatMap(([key, entry]) => {
      const normalizedKey = key.trim();
      const normalizedValue = typeof entry === 'string' ? entry.trim() : '';
      return normalizedKey && normalizedValue ? [[normalizedKey, normalizedValue]] : [];
    })
  );
}

function stringArray(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  return [...new Set(value.map((entry) => String(entry || '').trim()).filter(Boolean))];
}

function parameterOptionValues(value: unknown): Array<{ value: string; label: string; contextWindow?: number }> {
  return rows(value).flatMap((option) => {
    const optionValue = String(option.value || '').trim();
    const optionLabel = String(option.label || optionValue).trim();
    if (!optionValue || !optionLabel) return [];
    const contextWindow = Number(option.contextWindow);
    const entry: { value: string; label: string; contextWindow?: number } = { value: optionValue, label: optionLabel };
    if (Number.isFinite(contextWindow) && contextWindow > 0) entry.contextWindow = contextWindow;
    return [entry];
  });
}

function parameterOptions(value: unknown): DesktopModelOption['modelParameterOptions'] {
  return rows(value).flatMap((parameter) => {
    const id = String(parameter.id || '').trim();
    const label = String(parameter.label || id).trim();
    let kind: 'boolean' | 'enum' | null = null;
    if (parameter.kind === 'boolean' || parameter.kind === 'enum') kind = parameter.kind;
    const options = parameterOptionValues(parameter.options);
    return id && label && kind && options.length ? [{ id, label, kind, options }] : [];
  });
}

function parameterVariants(value: unknown): Array<Record<string, string>> {
  if (!Array.isArray(value)) return [];
  return value.map(stringRecord).filter((entry) => Object.keys(entry).length > 0);
}

function modelOption(value: unknown): DesktopModelOption | null {
  const option = recordOrNull(value);
  if (!option) return null;
  const provider = String(option.provider || '').trim();
  const model = String(option.model || '').trim();
  if (!provider || !model) return null;
  const hasResolvedEffort = 'resolvedEffort' in option;
  const resolvedEffort = readResolvedEffort(option.resolvedEffort);
  return {
    provider,
    model,
    display: String(option.display || model).trim() || model,
    ...(typeof option.created === 'number' && Number.isFinite(option.created) ? { created: option.created } : {}),
    ...(typeof option.releaseDate === 'string' ? { releaseDate: option.releaseDate } : {}),
    ...(typeof option.contextWindow === 'number' && Number.isFinite(option.contextWindow)
      ? { contextWindow: option.contextWindow }
      : {}),
    ...(typeof option.maxContextWindow === 'number' && Number.isFinite(option.maxContextWindow)
      ? { maxContextWindow: option.maxContextWindow }
      : {}),
    ...(typeof option.family === 'string' ? { family: option.family } : {}),
    ...(typeof option.latest === 'boolean' ? { latest: option.latest } : {}),
    ...(typeof option.description === 'string' ? { description: option.description } : {}),
    ...(option.supportsVision === true ? { supportsVision: true } : {}),
    effortOptions: effortOptions(option.effortOptions),
    fastCapable: option.fastCapable === true,
    fastEfforts: stringArray(option.fastEfforts),
    fastPreferred: option.fastPreferred === true,
    ...(typeof option.savedEffort === 'string' ? { savedEffort: option.savedEffort } : {}),
    ...(hasResolvedEffort ? { resolvedEffort } : {}),
    ...(typeof option.savedFast === 'boolean' ? { savedFast: option.savedFast } : {}),
    ...(readEffortAuto(option.savedEffortAuto) !== undefined
      ? { savedEffortAuto: readEffortAuto(option.savedEffortAuto) }
      : {}),
    ...(typeof option.savedContextPercent === 'number' && Number.isFinite(option.savedContextPercent)
      ? { savedContextPercent: option.savedContextPercent }
      : {}),
    ...(typeof option.savedHidden === 'boolean' ? { savedHidden: option.savedHidden } : {}),
    ...(option.favorite === true ? { favorite: true } : {}),
    ...(typeof option.defaultFast === 'boolean' ? { defaultFast: option.defaultFast } : {}),
    ...(option.autoEffortCapable === true ? { autoEffortCapable: true } : {}),
    ...agentRouteFields(option),
    modelParameterOptions: parameterOptions(option.modelParameterOptions),
    parameterVariants: parameterVariants(option.parameterVariants),
    defaultModelParameters: stringRecord(option.defaultModelParameters),
    savedModelParameters: stringRecord(option.savedModelParameters),
  };
}

export function readCachedModelCatalog(): CachedModelCatalog {
  try {
    const stored = JSON.parse(window.localStorage.getItem(catalogStorageKey(MODEL_CATALOG_STORAGE_KEY)) || 'null');
    const cached = record(stored);
    const models = Array.isArray(cached.models)
      ? cached.models
          .map(modelOption)
          .filter((entry): entry is DesktopModelOption => entry !== null)
          .slice(0, MODEL_CATALOG_LIMIT)
      : [];
    return {
      models,
      updatedAt: typeof cached.updatedAt === 'number' && Number.isFinite(cached.updatedAt) ? cached.updatedAt : 0,
    };
  } catch {
    return { models: [], updatedAt: 0 };
  }
}

let cachedCatalogRevision = 0;
const cachedCatalogListeners = new Set<() => void>();

/** Counts the writes of the cached catalog: what a reader derived from it holds while this stands. */
export function cachedModelCatalogRevision(): number {
  return cachedCatalogRevision;
}

interface AgentTierRoute {
  row: DesktopModelOption;
  effort: string;
}

let cachedRows: {
  revision: number;
  scope: string;
  rows: Map<string, DesktopModelOption>;
  tiers: Map<string, AgentTierRoute>;
} | null = null;

function cachedRowMaps(): NonNullable<typeof cachedRows> {
  const scope = catalogStorageScope();
  if (cachedRows?.revision !== cachedCatalogRevision || cachedRows.scope !== scope) {
    const models = readCachedModelCatalog().models;
    const rows = new Map(models.map((row) => [`${row.provider}:${row.model}`, row]));
    // An external agent runs one model at several tiers under ids of its own ("<model>-<tier>"); the core lists
    // the model once with the tiers as its efforts.
    const tiers = new Map<string, AgentTierRoute>();
    for (const row of models) {
      if (row.runner !== 'acp') continue;
      for (const option of row.effortOptions ?? []) {
        const key = `${row.provider}:${row.model}-${option.value}`;
        if (!rows.has(key)) tiers.set(key, { row, effort: option.value });
      }
    }
    cachedRows = { revision: cachedCatalogRevision, scope, rows, tiers };
  }
  return cachedRows;
}

/** A route saved under an external agent's own id of one tier of a model: the model's row and that tier as the
 *  route's effort. Undefined for any other route. */
export function cachedAgentTierRoute(provider: string, model: string): AgentTierRoute | undefined {
  return cachedRowMaps().tiers.get(`${provider}:${model}`);
}

/** The cached catalog's row of a route, read once per catalog write; a route under an agent's tier id reads as
 *  its model's row. */
export function cachedModelRow(provider: string, model: string): DesktopModelOption | undefined {
  const key = `${provider}:${model}`;
  const maps = cachedRowMaps();
  return maps.rows.get(key) ?? maps.tiers.get(key)?.row;
}

/** The agent's own name for a model in an external agent's picker row ("<agent> · <model>"); '' for the agent's own
 *  entry or any other text. */
export function agentNameInDisplay(display: string): string {
  const separator = display.indexOf(' · ');
  return separator >= 0 ? display.slice(separator + 3) : '';
}

const AGENT_MODEL_NAMES_STORAGE_KEY = 'mixdog.desktop-agent-model-names.v1';
let agentModelNames: { key: string; raw: string | null; names: Record<string, string> } | null = null;

// The catalog lists an agent's rows only while it is ready, and each answer replaces the cached catalog: the names
// are kept apart, never dropped, so a route on the agent stays named after a restart and with the agent off.
function storedAgentModelNames(scope = catalogStorageScope()): Record<string, string> {
  const key = catalogStorageKey(AGENT_MODEL_NAMES_STORAGE_KEY, scope);
  let raw: string | null;
  try {
    raw = window.localStorage.getItem(key);
  } catch {
    // Names stay in memory when browser storage is unavailable.
    return agentModelNames?.key === key ? agentModelNames.names : {};
  }
  if (agentModelNames?.key === key && agentModelNames.raw === raw) return agentModelNames.names;
  let names: Record<string, string> = {};
  try {
    names = Object.fromEntries(
      Object.entries(record(JSON.parse(raw || 'null'))).filter(
        (entry): entry is [string, string] => typeof entry[1] === 'string'
      )
    );
  } catch {
    names = {};
  }
  agentModelNames = { key, raw, names };
  return names;
}

/** An external agent's own name for `model`, as its picker row last carried it; '' when none was ever listed. */
export function agentModelName(provider: string, model: string): string {
  return storedAgentModelNames()[`${provider}:${model}`] || '';
}

function rememberAgentModelNames(models: readonly DesktopModelOption[], scope: string): void {
  const names = { ...storedAgentModelNames(scope) };
  let changed = false;
  for (const option of models) {
    const name = option.runner === 'acp' ? agentNameInDisplay(option.display) : '';
    const key = `${option.provider}:${option.model}`;
    if (!name || names[key] === name) continue;
    names[key] = name;
    changed = true;
  }
  if (!changed) return;
  const storageKey = catalogStorageKey(AGENT_MODEL_NAMES_STORAGE_KEY, scope);
  const raw = JSON.stringify(names);
  agentModelNames = { key: storageKey, raw, names };
  try {
    window.localStorage.setItem(storageKey, raw);
  } catch {
    // The names stay in memory for this window.
  }
}

export function subscribeCachedModelCatalog(listener: () => void): () => void {
  cachedCatalogListeners.add(listener);
  return () => void cachedCatalogListeners.delete(listener);
}

export function writeCachedModelCatalog(
  models: DesktopModelOption[],
  scope = catalogStorageScope()
): CachedModelCatalog {
  const catalog = { models: normalizeModelCatalog(models), updatedAt: Date.now() };
  rememberAgentModelNames(catalog.models, scope);
  try {
    window.localStorage.setItem(catalogStorageKey(MODEL_CATALOG_STORAGE_KEY, scope), JSON.stringify(catalog));
  } catch {
    // The live catalog remains usable when browser storage is unavailable.
  }
  cachedCatalogRevision += 1;
  for (const listener of [...cachedCatalogListeners]) listener();
  return catalog;
}

function normalizeModelCatalog(models: unknown): DesktopModelOption[] {
  if (!Array.isArray(models)) return [];
  const unique = new Map<string, DesktopModelOption>();
  for (const raw of models) {
    const option = modelOption(raw);
    if (option) unique.set(`${option.provider}:${option.model}`, option);
    if (unique.size >= MODEL_CATALOG_LIMIT) break;
  }
  return [...unique.values()];
}

export const PROVIDER_MODELS_FRESH_MS = 30_000;

/** Bounds on how long a PARTIAL answer (rows marked `catalogPartial`) is held
 *  before it is fetched again: the daemon's `catalogRetryAt`, clamped so a
 *  skewed remote clock can neither pin it nor make it spin. */
const PARTIAL_MODEL_CATALOG_MIN_MS = 1_000;
const PARTIAL_MODEL_CATALOG_MAX_MS = 60_000;

/** An EMPTY answer is a boot-time miss as often as it is a real "nothing
 *  connected": it is asked again soon instead of being held. */
const EMPTY_MODEL_CATALOG_RETRY_MS = 30_000;

/** When a partial or empty answer must be refetched, or null for a usable one. */
export function partialModelCatalogExpiry(models: readonly unknown[], now = Date.now()): number | null {
  if (models.length === 0) return now + EMPTY_MODEL_CATALOG_RETRY_MS;
  const partial = models.find(
    (row): row is DesktopModelOption => Boolean(row) && (row as { catalogPartial?: unknown }).catalogPartial === true
  );
  if (!partial) return null;
  const retryAt = Number(partial.catalogRetryAt);
  const wait = Number.isFinite(retryAt) ? retryAt - now : PROVIDER_MODELS_FRESH_MS;
  return now + Math.min(PARTIAL_MODEL_CATALOG_MAX_MS, Math.max(PARTIAL_MODEL_CATALOG_MIN_MS, wait));
}

type ProviderModelsApi = Partial<Pick<DesktopApi, 'listProviderModels'>>;

interface ProviderModelsFetchState {
  scope: string;
  generation: number;
  requestId: number;
  quick?: Promise<DesktopModelOption[]>;
  full?: Promise<DesktopModelOption[]>;
  complete?: { models: DesktopModelOption[]; expiresAt: number };
}

const PROVIDER_MODEL_FETCHES = new WeakMap<object, ProviderModelsFetchState>();
let providerModelsGeneration = 0;

function providerModelsFetchState(api: object): ProviderModelsFetchState {
  const scope = catalogStorageScope();
  const current = PROVIDER_MODEL_FETCHES.get(api);
  if (current && current.scope === scope && current.generation === providerModelsGeneration) return current;
  // Another device route or a provider change: nothing held answers for it.
  const created: ProviderModelsFetchState = { scope, generation: providerModelsGeneration, requestId: 0 };
  PROVIDER_MODEL_FETCHES.set(api, created);
  return created;
}

/** A quick answer is the full catalog only when the daemon says so on every
 *  row; an older daemon never does, and its caller keeps the full follow-up. */
function completeQuickAnswer(models: readonly unknown[]): boolean {
  // An external agent's entries are no provider's catalog: they never carry the mark.
  const catalog = models.filter((row) => (row as { runner?: unknown } | null)?.runner !== 'acp');
  return (
    catalog.length > 0 &&
    catalog.every((row) => Boolean(row) && (row as { catalogComplete?: unknown }).catalogComplete === true)
  );
}

export function fetchProviderModels(
  api: ProviderModelsApi,
  { quick = false, force = false }: { quick?: boolean; force?: boolean } = {}
): Promise<DesktopModelOption[]> {
  if (typeof api.listProviderModels !== 'function') return Promise.resolve([]);
  const state = providerModelsFetchState(api);
  if (!force) {
    const complete = state.complete;
    if (complete && Date.now() < complete.expiresAt) return Promise.resolve(complete.models);
    const joined = quick ? state.quick : state.full;
    if (joined) return joined;
  }
  const requestId = ++state.requestId;
  // Issued now, so the slot below is visible to the very next caller.
  const issued = new Promise<unknown>((resolve) =>
    resolve(api.listProviderModels!({ quick, ...(force ? { force: true } : {}) }))
  );
  const request = issued.then((value) => {
    const models: DesktopModelOption[] = Array.isArray(value) ? value : [];
    if (
      PROVIDER_MODEL_FETCHES.get(api) === state &&
      state.requestId === requestId &&
      models.length > 0 &&
      (!quick || completeQuickAnswer(models))
    ) {
      const now = Date.now();
      state.complete = {
        models,
        expiresAt: Math.min(now + PROVIDER_MODELS_FRESH_MS, partialModelCatalogExpiry(models, now) ?? Infinity),
      };
    }
    return models;
  });
  const slot = quick ? 'quick' : 'full';
  state[slot] = request;
  const release = () => {
    if (state[slot] === request) state[slot] = undefined;
  };
  void request.then(release, release);
  return request;
}

// The settings sweep and manual refresh share the last usable rows, including
// when the Models page is closed. Keep them separate from the picker's
// provisional quick answers, which cannot establish removals.
type ModelManagementApi = ProviderModelsApi & Partial<Pick<DesktopApi, 'invokeCapability'>>;

/** How each provider's latest listing ended, from the same read as the rows. A provider in neither has not answered yet. */
export interface ModelCatalogState {
  /** The rows are the provider's whole answer (`completeProviders`). */
  complete: ReadonlySet<string>;
  /** The listing answered with a reason its rows are not its whole answer (`failedProviders`): `{ message, errorKind }`
   *  when the user can act on it, else null (a cause that passes; the core asks again on its schedule). Null for a
   *  host that states no failures with its rows (v1.5.0): its reason is the provider setup's `catalogError`. */
  failed: ReadonlyMap<string, unknown> | null;
}

interface ModelManagementCache {
  scope: string;
  models?: DesktopModelOption[];
  /** From the last read that stated it. */
  state?: ModelCatalogState;
  pending?: { generation: number; force: boolean; result: Promise<DesktopModelOption[]> };
  listeners: Set<() => void>;
}

const MODEL_MANAGEMENT_CATALOGS = new WeakMap<ModelManagementApi, ModelManagementCache>();

function modelManagementCache(api: ModelManagementApi): ModelManagementCache {
  const scope = catalogStorageScope();
  const held = MODEL_MANAGEMENT_CATALOGS.get(api);
  if (held?.scope === scope) return held;
  const cache = { scope, listeners: held?.listeners ?? new Set<() => void>() };
  MODEL_MANAGEMENT_CATALOGS.set(api, cache);
  return cache;
}

export function heldModelManagementCatalog(api: ModelManagementApi): DesktopModelOption[] | undefined {
  return modelManagementCache(api).models;
}

/** How each provider's listing ended, as the last read said with its rows; undefined when no read said. */
export function heldModelManagementCatalogState(api: ModelManagementApi): ModelCatalogState | undefined {
  return modelManagementCache(api).state;
}

/** The first read that says how the listings ended is still on its way: an empty provider is not yet a known empty. */
export function modelManagementCatalogUnread(api: ModelManagementApi): boolean {
  const cache = modelManagementCache(api);
  return cache.pending != null && cache.state === undefined;
}

export function subscribeModelManagementCatalog(api: ModelManagementApi, listener: () => void): () => void {
  const { listeners } = modelManagementCache(api);
  listeners.add(listener);
  return () => void listeners.delete(listener);
}

export function readModelManagementCatalog(api: ModelManagementApi, force: boolean): Promise<DesktopModelOption[]> {
  const cache = modelManagementCache(api);
  const generation = providerModelsGeneration;
  if (cache.pending?.generation === generation && (!force || cache.pending.force)) return cache.pending.result;
  const options = { quick: false, ...(force ? { force: true } : {}) };
  const issued: Promise<DesktopModelOption[]> = Promise.resolve().then(async () => {
    const reply = await api.invokeCapability?.({
      capability: 'listProviderModels',
      args: [{ ...options, withCatalogState: true }],
    });
    const payload = record(reply?.value);
    const rows = Array.isArray(payload.models) ? payload.models : reply?.value;
    const models = Array.isArray(rows) ? normalizedProviderModels(rows) : await fetchProviderModels(api, options);
    const complete = new Set(Array.isArray(payload.completeProviders) ? payload.completeProviders : []);
    const failed = payload.failedProviders == null ? null : new Map(Object.entries(record(payload.failedProviders)));
    if (modelManagementCache(api) !== cache || generation !== providerModelsGeneration) {
      return heldModelManagementCatalog(api) ?? [];
    }
    if (cache.pending?.result !== issued) return cache.pending?.result ?? cache.models ?? [];
    const seen = new Set(models.map((row) => JSON.stringify([row.provider, row.model])));
    const reconciled = [
      ...models,
      ...(cache.models ?? []).filter(
        (row) => !complete.has(row.provider) && !seen.has(JSON.stringify([row.provider, row.model]))
      ),
    ];
    cache.models = reconciled;
    cache.state = Array.isArray(payload.completeProviders) ? { complete, failed } : undefined;
    for (const listener of cache.listeners) listener();
    return reconciled;
  });
  cache.pending = { generation, force, result: issued };
  for (const listener of cache.listeners) listener();
  const release = () => {
    if (cache.pending?.result !== issued) return;
    cache.pending = undefined;
    for (const listener of cache.listeners) listener();
  };
  void issued.then(release, release);
  return issued;
}

type SharedModelCatalogRequest = {
  api: DesktopApi;
  scope: string;
  isCurrent(): boolean;
  startedAt: number;
  /** A complete catalog is shared for a day; a partial one until its retry. */
  expiresAt: number;
  /** Both the full catalog and the setup have answered or failed. */
  settled: boolean;
  quick: Promise<DesktopModelOption[]>;
  full: Promise<DesktopModelOption[]>;
  setup: Promise<unknown>;
};

export const SHARED_MODEL_CATALOG_MAX_AGE_MS = 24 * 60 * 60_000;
let sharedModelCatalogRequest: SharedModelCatalogRequest | null = null;
let catalogGeneration = 0;
let forceNextCatalog = false;
const invalidationListeners = new Set<() => void>();

/** Forgets the shared request, so the next caller fetches again. Guarded by
 *  identity: a newer request must survive an older one's late failure. */
function dropSharedModelCatalogRequest(request: SharedModelCatalogRequest): void {
  if (sharedModelCatalogRequest === request) sharedModelCatalogRequest = null;
}

export function subscribeModelCatalogInvalidation(listener: () => void): () => void {
  const events = typeof window === 'undefined' ? null : window;
  if (invalidationListeners.size === 0) {
    events?.addEventListener?.('mixdog:remote-reconnected', invalidateSharedModelCatalogRequest);
    events?.addEventListener?.('mixdog:remote-state-gap', invalidateSharedModelCatalogRequest);
  }
  invalidationListeners.add(listener);
  return () => {
    invalidationListeners.delete(listener);
    if (invalidationListeners.size === 0) {
      events?.removeEventListener?.('mixdog:remote-reconnected', invalidateSharedModelCatalogRequest);
      events?.removeEventListener?.('mixdog:remote-state-gap', invalidateSharedModelCatalogRequest);
    }
  };
}

/** Drops the shared request and wakes mounted pickers after provider changes. */
export function invalidateSharedModelCatalogRequest(): void {
  catalogGeneration += 1;
  // Only a server window must bypass the daemon's proxied provider cache; a
  // local window keeps its plain re-read.
  if (isSshConnectionWindow()) forceNextCatalog = true;
  providerModelsGeneration += 1;
  sharedModelCatalogRequest = null;
  clearPartialExpiry();
  notifyModelCatalogListeners();
}

function notifyModelCatalogListeners(): void {
  for (const listener of [...invalidationListeners]) {
    queueMicrotask(() => {
      if (invalidationListeners.has(listener)) listener();
    });
  }
}

let partialExpiryTimer: ReturnType<typeof setTimeout> | null = null;

function clearPartialExpiry(): void {
  if (partialExpiryTimer !== null) clearTimeout(partialExpiryTimer);
  partialExpiryTimer = null;
}

function expirePartialModelCatalog(request: SharedModelCatalogRequest, models: readonly unknown[]): void {
  const expiresAt = partialModelCatalogExpiry(models);
  if (expiresAt === null) return;
  request.expiresAt = expiresAt;
  clearPartialExpiry();
  partialExpiryTimer = setTimeout(() => {
    partialExpiryTimer = null;
    if (sharedModelCatalogRequest !== request) return;
    sharedModelCatalogRequest = null;
    notifyModelCatalogListeners();
  }, expiresAt - Date.now());
}

/** Opening a model picker asks the daemon again: which models a subscription
 *  lists depends on a client version only the daemon can look up, so an answer
 *  held here cannot tell that it went stale. A request still on the wire is
 *  kept, so opening while one loads asks once. */
export function releaseSettledModelCatalogRequest(): void {
  const held = sharedModelCatalogRequest;
  if (!held?.settled) return;
  sharedModelCatalogRequest = null;
  const fetched = PROVIDER_MODEL_FETCHES.get(held.api);
  if (fetched) fetched.complete = undefined;
}

export function requestModelCatalog(api: DesktopApi): SharedModelCatalogRequest {
  const scope = catalogStorageScope();
  const current = sharedModelCatalogRequest;
  if (current && current.api === api && current.scope === scope && Date.now() < current.expiresAt) {
    return current;
  }
  const forceSetup = forceNextCatalog;
  forceNextCatalog = false;
  const generation = ++catalogGeneration;
  const isCurrent = () => generation === catalogGeneration && scope === catalogStorageScope();
  const quick = fetchProviderModels(api, { quick: true }).then(normalizeModelCatalog);
  const quickSettled = quick.catch(() => []);
  // A quick answer that was already the full catalog leaves this read to the
  // shared result instead of the wire.
  const full = quickSettled
    .then(() => fetchProviderModels(api, { quick: false, force: forceSetup }))
    .then((models) => {
      if (!isCurrent()) return normalizeModelCatalog(models);
      const rows = Array.isArray(models) ? models : [];
      expirePartialModelCatalog(request, rows);
      // An empty answer must not replace the last good catalog on disk.
      return rows.length ? writeCachedModelCatalog(rows, scope).models : [];
    });
  const setup = quickSettled
    .then(() =>
      invokeOrHeld(api, {
        capability: 'getProviderSetup',
        args: forceSetup ? [{ force: true }] : [],
      })
    )
    // Settings may render the offline snapshot, but a picker must retry it
    // instead of caching an empty authenticated-provider set for a day.
    .then((result) => requireDesktopProviders(result?.value));
  const request: SharedModelCatalogRequest = {
    api,
    scope,
    isCurrent,
    startedAt: Date.now(),
    expiresAt: Date.now() + SHARED_MODEL_CATALOG_MAX_AGE_MS,
    settled: false,
    quick,
    full,
    setup,
  };
  sharedModelCatalogRequest = request;
  void Promise.allSettled([full, setup]).then(() => {
    request.settled = true;
  });
  // Eviction rides a DERIVED promise: the caller still receives the original
  // rejection, and the derived one is handled so nothing reports unhandled.
  void full.catch(() => dropSharedModelCatalogRequest(request));
  void setup.catch(() => dropSharedModelCatalogRequest(request));
  return request;
}

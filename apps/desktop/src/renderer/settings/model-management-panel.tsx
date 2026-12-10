import { ChevronRight, RefreshCw, Search, Star } from 'lucide-react';
import { useCallback, useId, useMemo, useRef, useState, useSyncExternalStore } from 'react';

import type { DesktopModelOption } from '../../shared/contract';
import { errorMessage } from '../editor-pane-session-errors';
import { t } from '../i18n';
import { useMobileBack } from '../mobile-back';
import { scrimDismiss } from '../scrim-dismiss';
import { describeError, ErrorNotice, errorMessageText, errorSummary } from '../ErrorNotice';
import {
  connectedProviderEntries,
  customProviderDisplayNames,
  providerCatalogFailure,
  resolveProviderDisplayName,
} from '../model-catalog';
import {
  heldModelManagementCatalog,
  heldModelManagementCatalogState,
  modelManagementCatalogUnread,
  type ModelCatalogState,
  readModelManagementCatalog,
  subscribeModelManagementCatalog,
} from '../model-catalog-cache';
import {
  autoHiddenModelKeys,
  customModelHiddenFlags,
  explicitModelHidden,
  modelKey,
  modelListed,
  modelPreferenceChanges,
  orderModelsByRecency,
  takeRequestedModelManagementProvider,
  type ModelPreferenceChange,
  type ModelPreferenceState,
} from '../model-visibility';
import { agentServiceProvider, modelDisplayName, providerDisplayRank } from '../provider-display';
import { record } from '../record-utils';
import { ActionButton, Group, ListEmpty } from './capability-controls';
import { DialogCloseGlyphs } from '../ui/primitives';
import { sectionLoaded, type PanelContext, type RecordValue } from './capability-data';
import { providerPageOrder } from './custom-provider-section';
import { emptyStateHost } from '../empty-state-host';

/** One model row of the card, with its saved state. */
export interface ManagedModel {
  provider?: string;
  model: string;
  name: string;
  /** Left out of /model by the family limit, with no explicit choice. */
  autoHidden: boolean;
  saved: ModelPreferenceState;
}

/** A connected provider and its models, as Model management lists them. */
interface ManagedProvider {
  id: string;
  /** All provider ids grouped under this card when multiple presets share one agent. */
  providerIds?: readonly string[];
  name: string;
  kind: string;
  models: ManagedModel[];
  shown: number;
  /** Why the provider's model list failed, when the user can act on it (ErrorNotice's input); null otherwise. */
  catalogError: unknown;
  /** No model, and the provider's listing has not answered yet: its models are still on their way. */
  loading: boolean;
  /** No model, and the listing answered with a cause that passes: it is asked again on its own. */
  unloaded: boolean;
  clientManagedVisibility?: boolean;
}

function agentGroupId(provider: string): string {
  const service = agentServiceProvider(provider);
  return service ? `acp:${service}` : provider;
}

function matchesManagedProvider(provider: ManagedProvider, id: string): boolean {
  if (!id) return false;
  return (
    provider.id === id ||
    (provider.providerIds?.includes(id) ?? false) ||
    provider.id === agentGroupId(id)
  );
}

/** The provider's console lists no model this account can use (`console_no_models`). */
function noConsoleModels(reason: unknown): boolean {
  return record(record(reason).errorKind).code === 'console_no_models';
}

/** The next step under a headline of the app's own, where it has one. */
function reasonRecovery(reason: unknown): string | undefined {
  return noConsoleModels(reason) ? t('Check the setup in the OpenCode console, then refresh.') : undefined;
}

/** A told listing reason's headline: the app's own copy for a failure it has words for (a sign-in, a plan, a limit),
 *  else what failed, with the reason's own text behind "Show details". */
function reasonSummary(reason: unknown): string | undefined {
  if (noConsoleModels(reason)) return t('No models are available.');
  return describeError(reason).kind === 'unknown' ? t("Couldn't load models") : undefined;
}

/** The Providers page control that fixes a told reason, by the kind it presents as: a sign-in, or the address the
 *  provider is reached at (nothing answers there, or the name does not exist). */
const REASON_REMEDY: Record<string, string> = { reauth: 'Sign in', authentication: 'Sign in', connection: 'Providers' };

function reasonRemedy(reason: unknown): string | undefined {
  return REASON_REMEDY[describeError(reason).kind];
}

function providerKind(entry: RecordValue): string {
  if (entry.custom === true) return t('Custom provider');
  if (entry.group === 'oauth') return t('OAuth');
  if (entry.group === 'local') return t('Local');
  return t('API key');
}

/** Connected providers with their models (newest first) and saved states.
 *  Unconnected providers are not listed at all. `data.catalogState`, when a
 *  read said, is how each provider's listing ended, read with those models. */
export function modelManagementProviders(data: Record<string, unknown>): ManagedProvider[] {
  const setup = data.providerSetup;
  const state = (data.catalogState as ModelCatalogState | undefined) ?? null;
  const catalog = orderModelsByRecency(Array.isArray(data.models) ? (data.models as DesktopModelOption[]) : []);
  const autoHidden = autoHiddenModelKeys(catalog);
  const customFlags = customModelHiddenFlags(setup);
  const names = customProviderDisplayNames(setup);
  // The Providers page's order, not the setup's api/oauth/local grouping.
  const order = providerPageOrder(record(setup));
  const rank = (entry: RecordValue) => {
    const index = order.indexOf(String(entry.id || entry.provider || ''));
    return index < 0 ? order.length : index;
  };
  const connected = connectedProviderEntries(setup).sort((a, b) => rank(a) - rank(b));
  const managedRow = (option: DesktopModelOption, hidden: boolean, hiddenFavorites: ReadonlySet<string>): ManagedModel => ({
    provider: option.provider,
    model: option.model,
    name: modelDisplayName(option.model, option.provider, option.display),
    autoHidden:
      !hidden &&
      autoHidden.has(modelKey(option.provider, option.model)) &&
      explicitModelHidden(option, customFlags) === undefined,
    saved: {
      shown: !hidden && modelListed(option, autoHidden, customFlags),
      favorite: hidden ? hiddenFavorites.has(option.model) : option.favorite === true,
    },
  });
  const providers: ManagedProvider[] = connected.map((entry) => {
    const id = String(entry.id || entry.provider || '');
    const hiddenFavorites = new Set(Array.isArray(entry.hiddenFavoriteModels) ? entry.hiddenFavoriteModels : []);
    const hiddenModels = new Map<string, string>();
    if (entry.custom === true) {
      for (const raw of Array.isArray(entry.models) ? entry.models : []) {
        const row = record(raw);
        if (typeof row.id === 'string' && row.hidden === true) {
          hiddenModels.set(row.id, String(row.name || row.id));
        }
      }
      for (const [model, raw] of Object.entries(record(entry.modelOverrides))) {
        const over = record(raw);
        if (over.hidden === true) {
          hiddenModels.set(model, String(over.name || hiddenModels.get(model) || model).trim() || model);
        }
        if (over.hidden === false) hiddenModels.delete(model);
      }
    }
    const models: ManagedModel[] = catalog
      .filter((option) => option.provider === id)
      .map((option) => managedRow(option, hiddenModels.has(option.model), hiddenFavorites));
    // A hidden custom model leaves the runtime catalog; its override still
    // names it, so it can be checked again here.
    for (const [model, name] of hiddenModels) {
      if (models.some((row) => row.model === model)) continue;
      models.push({
        provider: id,
        model,
        name,
        autoHidden: false,
        saved: { shown: false, favorite: hiddenFavorites.has(model) },
      });
    }
    // A host that states its failures with the rows is read from that one read; an older one states the reason with
    // the provider setup, and every provider it lists has answered.
    const failures = state?.failed ?? null;
    const reason = failures ? failures.get(id) : entry.catalogError;
    const failed = failures ? failures.has(id) : reason != null;
    const answered =
      data.catalogUnread !== true && (state == null || failures == null || failed || state.complete.has(id));
    return {
      id,
      name: resolveProviderDisplayName(id, names),
      kind: providerKind(entry),
      models,
      shown: models.filter((row) => row.saved.shown).length,
      catalogError: providerCatalogFailure({ catalogError: reason }),
      loading: models.length === 0 && !answered,
      unloaded: models.length === 0 && failed && reason == null,
      clientManagedVisibility: entry.custom === true && record(setup).managedByClient === true,
    };
  });

  const connectedIds = new Set(providers.map((provider) => provider.id));
  const oauthIds = new Set(
    connected.filter((entry) => entry.group === 'oauth').map((entry) => String(entry.id || entry.provider || ''))
  );
  // External ACP agents are not setup providers; group presets of one service into one card, as /model does.
  const agentGroups = new Map<string, { id: string; primaryProvider: string; providers: string[]; options: DesktopModelOption[] }>();
  for (const option of catalog) {
    if (option.runner !== 'acp' || connectedIds.has(option.provider)) continue;
    const key = agentGroupId(option.provider);
    const existing = agentGroups.get(key);
    if (existing) {
      if (!existing.providers.includes(option.provider)) existing.providers.push(option.provider);
      existing.options.push(option);
    } else {
      agentGroups.set(key, {
        id: key,
        primaryProvider: option.provider,
        providers: [option.provider],
        options: [option],
      });
    }
  }
  const emptyFavorites = new Set<string>();
  const agentEntries = [...agentGroups.values()]
    .map((group): ManagedProvider => {
      const models = group.options.map((option) => managedRow(option, false, emptyFavorites));
      const failures = state?.failed ?? null;
      const reason = failures ? group.providers.map((pid) => failures.get(pid)).find((value) => value != null) : null;
      return {
        id: group.id,
        providerIds: group.providers,
        name: resolveProviderDisplayName(group.primaryProvider, names),
        kind: t('Agent'),
        models,
        shown: models.filter((row) => row.saved.shown).length,
        catalogError: providerCatalogFailure({ catalogError: reason }),
        loading: false,
        unloaded: false,
      };
    })
    .sort((left, right) => {
      const leftProvider = left.providerIds?.[0] ?? left.id;
      const rightProvider = right.providerIds?.[0] ?? right.id;
      return (
        providerDisplayRank(leftProvider) - providerDisplayRank(rightProvider) ||
        left.name.localeCompare(right.name) ||
        left.id.localeCompare(right.id)
      );
    });
  for (const agent of agentEntries) {
    const firstProvider = agent.providerIds?.[0] ?? agent.id;
    const sibling = providers.findIndex((entry) => entry.id === agentServiceProvider(firstProvider));
    const at =
      sibling >= 0
        ? sibling + 1
        : providers.reduce((index, entry, idx) => (oauthIds.has(entry.id) ? idx + 1 : index), 0);
    providers.splice(at, 0, agent);
  }
  return providers;
}

function shownLabel(shown: number, total: number): string {
  return t('{{shown}} / {{total}} shown', { shown, total });
}

export function ModelManagementPanel({ api, data, snapshot, run, openCategory }: PanelContext) {
  const subscribe = useCallback((listener: () => void) => subscribeModelManagementCatalog(api, listener), [api]);
  const getModels = useCallback(() => heldModelManagementCatalog(api), [api]);
  const getState = useCallback(() => heldModelManagementCatalogState(api), [api]);
  const models = useSyncExternalStore(subscribe, getModels) ?? data.models;
  const catalogState = useSyncExternalStore(subscribe, getState);
  const getUnread = useCallback(() => modelManagementCatalogUnread(api), [api]);
  const catalogUnread = useSyncExternalStore(subscribe, getUnread);
  const [refreshing, setRefreshing] = useState(false);
  const [refreshError, setRefreshError] = useState<unknown>(null);
  const [openId, setOpenId] = useState(takeRequestedModelManagementProvider);
  const setup = record(data.providerSetup);
  const ready =
    sectionLoaded(data, 'providerSetup') &&
    setup.unavailable !== true &&
    [setup.api, setup.oauth, setup.local].some(Array.isArray) &&
    Array.isArray(models);
  const pendingSetup = setup.pendingSecrets === true;
  const lastProviders = useRef(new Map<string, ManagedProvider>());
  const providers = useMemo(() => {
    // While the data reloads, the list (and any open card) stays as it was.
    if (!ready) return [...lastProviders.current.values()];
    const next = modelManagementProviders({ ...data, models, catalogState, catalogUnread });
    if (pendingSetup) {
      const seen = new Set(next.map((provider) => provider.id));
      next.push(...[...lastProviders.current.values()].filter((provider) => !seen.has(provider.id)));
    }
    lastProviders.current = new Map(next.map((provider) => [provider.id, provider]));
    return next;
  }, [data, models, catalogState, catalogUnread, ready, pendingSetup]);
  const found = providers.find((provider) => matchesManagedProvider(provider, openId)) || null;
  const openSnapshot = useRef<ManagedProvider | null>(null);
  if (found) openSnapshot.current = found;
  // A provider that vanishes under an open card keeps the card (with a notice).
  const open =
    found ??
    (openId && openSnapshot.current && matchesManagedProvider(openSnapshot.current, openId)
      ? openSnapshot.current
      : null);
  if (!ready && !open) {
    return (
      <div className="settings-panel-placeholder mx-empty-state" ref={emptyStateHost} role="status" aria-busy="true">
        <span>{t('Loading providers…')}</span>
      </div>
    );
  }
  const active = record(snapshot);
  const activeProvider = String(active.provider || '');
  const openMatchesActive = open != null && matchesManagedProvider(open, activeProvider);
  const refresh = async () => {
    setRefreshing(true);
    setRefreshError(null);
    try {
      await readModelManagementCatalog(api, true);
    } catch (error) {
      setRefreshError(error);
    } finally {
      setRefreshing(false);
    }
  };
  return (
    <>
      <Group title={t('Connected providers')}>
        {providers.length === 0 && <ListEmpty text={t('No connected providers.')} />}
        {providers.map((provider) => (
          <button
            type="button"
            key={provider.id}
            className="model-mgmt-provider"
            data-model-provider={provider.id}
            onClick={() => setOpenId(provider.id)}
          >
            <span className="model-mgmt-provider-copy">
              <b>{provider.name}</b>
              <small>{provider.kind}</small>
              {provider.catalogError != null && (
                <small
                  className="model-mgmt-provider-error"
                  title={errorMessageText(provider.catalogError) || undefined}
                >
                  {reasonSummary(provider.catalogError) ?? errorSummary(provider.catalogError)}
                </small>
              )}
            </span>
            <span className="model-mgmt-provider-count" aria-busy={provider.loading || undefined}>
              {provider.loading
                ? t('Loading models…')
                : provider.unloaded
                  ? t("Couldn't load models")
                  : shownLabel(provider.shown, provider.models.length)}
            </span>
            <ChevronRight size={16} aria-hidden="true" />
          </button>
        ))}
      </Group>
      {open && (
        <ModelManagementCard
          key={open.id}
          provider={open}
          disconnected={!found}
          inUse={openMatchesActive ? String(active.model || '') : ''}
          inUseProvider={openMatchesActive ? activeProvider : ''}
          refreshing={refreshing}
          refreshError={refreshError}
          onRefresh={() => void refresh()}
          onOpenProviders={openCategory && (() => openCategory('providers'))}
          onSave={async (changes, byProvider) => {
            const groups = byProvider ?? [{ provider: open.id, changes }];
            for (const group of groups) {
              await run('setModelPreferences', [group.provider, group.changes], 'model-preferences', true, false, 'throw');
            }
          }}
          onClose={() => setOpenId('')}
        />
      )}
    </>
  );
}

type ModelFilter = 'all' | 'shown' | 'hidden' | 'inuse';

const FILTERS: ReadonlyArray<readonly [ModelFilter, string]> = [
  ['all', 'All'],
  ['shown', 'Shown'],
  ['hidden', 'Hidden'],
  ['inuse', 'In use'],
];

const PAGE_SIZE = 100;

export interface ProviderModelPreferenceChanges {
  provider: string;
  changes: ModelPreferenceChange[];
}

/** The provider's card over the list (settings detail dialog): X / Cancel
 *  discard, Save applies every pending change at once. */
export function ModelManagementCard({
  provider,
  disconnected = false,
  inUse,
  inUseProvider = '',
  refreshing,
  refreshError,
  onRefresh,
  onOpenProviders,
  onSave,
  onClose,
}: {
  provider: ManagedProvider;
  /** The provider left the connected list while the card was open. */
  disconnected?: boolean;
  /** The model the current route runs on this provider, '' when none. */
  inUse: string;
  /** Real provider id for `inUse` when a card groups multiple providers. */
  inUseProvider?: string;
  refreshing: boolean;
  refreshError: unknown;
  onRefresh(): void;
  /** Opens the Providers page, where a sign-in is made; absent where the host has none. */
  onOpenProviders?: () => void;
  onSave(
    changes: ModelPreferenceChange[],
    byProvider?: readonly ProviderModelPreferenceChanges[]
  ): Promise<void>;
  onClose(): void;
}) {
  const titleId = useId();
  const [query, setQuery] = useState('');
  const [filter, setFilter] = useState<ModelFilter>('all');
  const [edits, setEdits] = useState<ReadonlyMap<string, Partial<ModelPreferenceState>>>(new Map());
  const [limit, setLimit] = useState(PAGE_SIZE);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState('');
  const rowProvider = (row: ManagedModel) => row.provider ?? provider.id;
  const rowKey = (row: ManagedModel) => modelKey(rowProvider(row), row.model);
  const stateOf = (row: ManagedModel) => ({ ...row.saved, ...edits.get(rowKey(row)) });
  const isInUse = (row: ManagedModel) =>
    Boolean(inUse) && row.model === inUse && (!inUseProvider || rowProvider(row) === inUseProvider);
  const modelsByProvider = new Map<string, ManagedModel[]>();
  for (const row of provider.models) {
    const pid = rowProvider(row);
    const list = modelsByProvider.get(pid);
    if (list) list.push(row);
    else modelsByProvider.set(pid, [row]);
  }
  const changesByProvider: ProviderModelPreferenceChanges[] = [];
  for (const [pid, groupModels] of modelsByProvider) {
    const groupChanges = modelPreferenceChanges(
      new Map(groupModels.map((row) => [row.model, row.saved])),
      new Map(groupModels.map((row) => [row.model, stateOf(row)]))
    );
    if (groupChanges.length > 0) changesByProvider.push({ provider: pid, changes: groupChanges });
  }
  const changes = changesByProvider.flatMap((group) => group.changes);
  const shown = provider.models.filter((row) => stateOf(row).shown).length;
  const failedEmpty = provider.catalogError != null && provider.models.length === 0;
  const remedy = provider.catalogError != null ? reasonRemedy(provider.catalogError) : undefined;
  const needle = query.trim().toLocaleLowerCase();
  let emptyText = t('No matching models.');
  if (needle) emptyText = t('No models match “{{query}}”', { query: query.trim() });
  else if (provider.loading) emptyText = t('Loading models…');
  else if (provider.unloaded) emptyText = t("Couldn't load models");
  const rows = provider.models.filter((row) => {
    if (needle && !`${row.name} ${row.model}`.toLocaleLowerCase().includes(needle)) return false;
    if (filter === 'shown') return stateOf(row).shown;
    if (filter === 'hidden') return !stateOf(row).shown;
    if (filter === 'inuse') return isInUse(row);
    return true;
  });
  const edit = (targets: readonly ManagedModel[], patch: Partial<ModelPreferenceState>) =>
    setEdits((current) => {
      const next = new Map(current);
      for (const row of targets) {
        const key = rowKey(row);
        const draft = { ...current.get(key), ...patch };
        if (patch.shown === row.saved.shown) delete draft.shown;
        if (patch.favorite === row.saved.favorite) delete draft.favorite;
        next.set(key, draft);
      }
      return next;
    });
  const save = async () => {
    setSaving(true);
    setError('');
    try {
      await onSave(changes, changesByProvider);
      onClose();
    } catch (reason) {
      setError(errorMessage(reason));
    } finally {
      setSaving(false);
    }
  };
  useMobileBack(
    true,
    () => {
      if (saving) return false;
      onClose();
    },
    'modal'
  );
  return (
    // Scrim click-to-dismiss; keyboard dismissal is the close button and Escape.
    <div
      className="settings-oauth-layer"
      {...scrimDismiss(() => {
        if (!saving) onClose();
      })}
    >
      <section
        className="settings-oauth-dialog model-mgmt-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        data-settings-nested-dialog
        data-model-card={provider.id}
      >
        <header>
          <div>
            <h3 id={titleId}>{provider.name}</h3>
          </div>
          <button type="button" aria-label={t('Close')} data-settings-nested-close disabled={saving} onClick={onClose}>
            <DialogCloseGlyphs />
          </button>
        </header>
        <div className="model-mgmt-dialog-body">
          <div className="model-mgmt-head">
            <h4>{t('Models')}</h4>
            <p>{shownLabel(shown, provider.models.length)}</p>
          </div>
          <div className="model-mgmt-tools">
            <div className="model-mgmt-tools-top">
              <label className="model-mgmt-search">
                <Search size={16} aria-hidden="true" />
                <input
                  type="search"
                  value={query}
                  placeholder={t('Search model name or ID')}
                  aria-label={t('Search models')}
                  autoComplete="off"
                  spellCheck={false}
                  onChange={(event) => {
                    setQuery(event.target.value);
                    setLimit(PAGE_SIZE);
                  }}
                />
              </label>
              <ActionButton disabled={refreshing || saving} onClick={onRefresh}>
                <RefreshCw size={14} aria-hidden="true" />
                {t('Refresh models')}
              </ActionButton>
            </div>
            <fieldset className="model-mgmt-chips" aria-label={t('Filter')}>
              {FILTERS.map(([value, label]) => (
                <button
                  type="button"
                  key={value}
                  aria-pressed={filter === value}
                  onClick={() => {
                    setFilter(value);
                    setLimit(PAGE_SIZE);
                  }}
                >
                  {t(label)}
                </button>
              ))}
            </fieldset>
            <div className="model-mgmt-bulk">
              <span>{t('{{count}} items', { count: rows.length })}</span>
              <ActionButton
                disabled={saving || provider.clientManagedVisibility || rows.length === 0}
                onClick={() => edit(rows, { shown: true })}
              >
                {t('Select all')}
              </ActionButton>
              <ActionButton
                disabled={saving || provider.clientManagedVisibility || rows.length === 0}
                onClick={() => edit(rows, { shown: false })}
              >
                {t('Deselect all')}
              </ActionButton>
            </div>
          </div>
          {disconnected && (
            <p className="settings-error" role="status">
              {t('Not connected')}
            </p>
          )}
          {refreshError != null && <ErrorNotice error={refreshError} role="status" />}
          {provider.catalogError != null && (
            <ErrorNotice
              error={provider.catalogError}
              summary={reasonSummary(provider.catalogError)}
              recovery={reasonRecovery(provider.catalogError)}
              role="status"
              action={
                onOpenProviders &&
                remedy && (
                  <button type="button" onClick={onOpenProviders}>
                    {t(remedy)}
                  </button>
                )
              }
            />
          )}
          {rows.length === 0 ? (
            // A failed list is explained by the notice above; "No matching models" would hide it.
            !failedEmpty && (
              <div className="model-mgmt-empty mx-empty-state" ref={emptyStateHost}>
                <b>{emptyText}</b>
                {needle && <ActionButton onClick={() => setQuery('')}>{t('Clear search')}</ActionButton>}
              </div>
            )
          ) : (
            <ul className="model-mgmt-list">
              {rows.slice(0, limit).map((row) => {
                const state = stateOf(row);
                return (
                  <li
                    key={rowKey(row)}
                    className="model-mgmt-row"
                    data-model-row={row.model}
                    data-shown={state.shown ? 'true' : 'false'}
                  >
                    <input
                      type="checkbox"
                      checked={state.shown}
                      disabled={saving || provider.clientManagedVisibility}
                      aria-label={t('Show {{name}} in /model', { name: row.name })}
                      onChange={(event) => edit([row], { shown: event.target.checked })}
                    />
                    <span className="model-mgmt-main">
                      <span className="model-mgmt-name">{row.name}</span>
                      {row.name !== row.model && <code className="model-mgmt-id">{row.model}</code>}
                    </span>
                    <span className="model-mgmt-badges">
                      {isInUse(row) && (
                        <span className="model-mgmt-badge" data-tone="ok">
                          <i aria-hidden="true" />
                          {t('In use')}
                        </span>
                      )}
                      {!state.shown && row.autoHidden && (
                        <span
                          className="model-mgmt-badge"
                          title={t('Hidden automatically because a newer model of the same family exists.')}
                        >
                          {t('Auto-hidden (family)')}
                        </span>
                      )}
                      {!state.shown && !row.autoHidden && <span className="model-mgmt-badge">{t('Hidden')}</span>}
                    </span>
                    <button
                      type="button"
                      className="model-mgmt-star"
                      aria-pressed={state.favorite}
                      aria-label={t('{{name}} favorite', { name: row.name })}
                      disabled={saving}
                      onClick={() => edit([row], { favorite: !state.favorite })}
                    >
                      <Star size={16} aria-hidden="true" />
                    </button>
                  </li>
                );
              })}
            </ul>
          )}
          {rows.length > limit && (
            <div className="model-mgmt-more">
              <ActionButton onClick={() => setLimit(rows.length)}>
                {t('Show {{count}} more', { count: rows.length - limit })}
              </ActionButton>
            </div>
          )}
          {error ? <ErrorNotice error={error} /> : null}
        </div>
        <footer>
          {changes.length > 0 && (
            <span className="model-mgmt-changed" role="status">
              {t('{{count}} changed', { count: changes.length })}
            </span>
          )}
          <button type="button" disabled={saving} onClick={onClose}>
            {t('Cancel')}
          </button>
          <button
            type="button"
            className="primary"
            disabled={saving || changes.length === 0}
            onClick={() => void save()}
          >
            {t('Save')}
          </button>
        </footer>
      </section>
    </div>
  );
}

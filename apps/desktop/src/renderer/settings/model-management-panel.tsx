import { ChevronRight, RefreshCw, Search, Star } from 'lucide-react';
import { useCallback, useId, useMemo, useRef, useState, useSyncExternalStore } from 'react';

import type { DesktopModelOption } from '../../shared/contract';
import { errorMessage } from '../editor-pane-session-errors';
import { t } from '../i18n';
import { useMobileBack } from '../mobile-back';
import { OpenSelect } from '../OpenSelect';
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
  readStoredModelPreferences,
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
import { offersPersistent } from '../persistent-effort';
import { record } from '../record-utils';
import { ActionButton, Group, ListEmpty, SettingsPanelPlaceholder } from './capability-controls';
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
  /** The catalog row `saved` was read from: a later catalog read brings a new one. */
  source?: DesktopModelOption;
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
  /** A custom provider: its hidden flags live in its setup entry, not on catalog rows. */
  custom?: boolean;
}

function agentGroupId(provider: string): string {
  const service = agentServiceProvider(provider);
  return service ? `acp:${service}` : provider;
}

function matchesManagedProvider(provider: ManagedProvider, id: string): boolean {
  if (!id) return false;
  return provider.id === id || (provider.providerIds?.includes(id) ?? false) || provider.id === agentGroupId(id);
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

/** A custom provider's hidden models, id → display name: hidden on its row or by an override, unless an override shows
 *  it again. */
function customHiddenModels(entry: RecordValue): Map<string, string> {
  const hiddenModels = new Map<string, string>();
  if (entry.custom !== true) return hiddenModels;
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
  return hiddenModels;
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
  const managedRow = (
    option: DesktopModelOption,
    hidden: boolean,
    hiddenFavorites: ReadonlySet<string>
  ): ManagedModel => ({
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
    source: option,
  });
  // A host that states its failures with the rows is read from that one read; an older one states the reason with
  // the provider setup, and every provider it lists has answered.
  const failures = state?.failed ?? null;
  const providers: ManagedProvider[] = connected.map((entry) => {
    const id = String(entry.id || entry.provider || '');
    const hiddenFavorites = new Set(Array.isArray(entry.hiddenFavoriteModels) ? entry.hiddenFavoriteModels : []);
    const hiddenModels = customHiddenModels(entry);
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
      custom: entry.custom === true,
    };
  });

  const connectedIds = new Set(providers.map((provider) => provider.id));
  const oauthIds = new Set(
    connected.filter((entry) => entry.group === 'oauth').map((entry) => String(entry.id || entry.provider || ''))
  );
  // External ACP agents are not setup providers; group presets of one service into one card, as /model does.
  const agentGroups = new Map<
    string,
    { id: string; primaryProvider: string; providers: string[]; options: DesktopModelOption[] }
  >();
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
      const reason = failures ? group.providers.map((pid) => failures.get(pid)).find((value) => value != null) : null;
      return {
        id: group.id,
        providerIds: group.providers,
        name: resolveProviderDisplayName(group.primaryProvider, names),
        kind: 'ACP',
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

function providerCountLabel(provider: ManagedProvider): string {
  if (provider.loading) return t('Loading models…');
  if (provider.unloaded) return t("Couldn't load models");
  return shownLabel(provider.shown, provider.models.length);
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
  if (!ready && !open && providers.length === 0) return <SettingsPanelPlaceholder label={t('Loading providers…')} />;
  const active = record(snapshot);
  const activeProvider = String(active.provider || '');
  const openMatchesActive = open != null && matchesManagedProvider(open, activeProvider);
  // Persistent reasoning's usage note stands where a model of a provider listed above (a connected one) offers it.
  const connectedIds = new Set(providers.flatMap((provider) => provider.providerIds ?? [provider.id]));
  const persistentOffered =
    Array.isArray(models) &&
    (models as DesktopModelOption[]).some(
      (entry) =>
        connectedIds.has(entry.provider) && offersPersistent((entry.effortOptions ?? []).map((option) => option.value))
    );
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
              {providerCountLabel(provider)}
            </span>
            <ChevronRight size={16} aria-hidden="true" />
          </button>
        ))}
      </Group>
      {persistentOffered && (
        <Group>
          <div className="mixdog-settings__row" data-settings-note="persistent">
            <div className="mixdog-settings__copy">
              <span className="mixdog-settings__row-title">{t('Persistent mode')}</span>
              <span className="mixdog-settings__row-desc">
                {t('Keep working on long-running tasks. You may reach your usage limits sooner.')}
              </span>
            </div>
          </div>
        </Group>
      )}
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
          onSave={async (group) => {
            await run(
              'setModelPreferences',
              [group.provider, group.changes],
              'model-preferences',
              true,
              false,
              'throw'
            );
          }}
          onReadStored={() => readStoredModelPreferences(api)}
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

interface ProviderModelPreferenceChanges {
  provider: string;
  changes: ModelPreferenceChange[];
}

/** A field as the card last read it stored: its value, or null when the read could not tell. */
type StoredFields = Partial<Record<keyof ModelPreferenceState, boolean | null>>;

/** A read-back of one row, and the catalog row it was taken over: a newer catalog read of the row supersedes it. */
interface StoredRead {
  fields: StoredFields;
  source?: DesktopModelOption;
}

/** A Save that a write rejected: what it set out to write, and why it failed. */
interface RejectedSave {
  groups: readonly ProviderModelPreferenceChanges[];
  reason: unknown;
}

/** The card's edits over what is stored. The baseline is each row's catalog `saved`, overridden by the card's own
 *  read-back of the row until the catalog reads the row again. */
function useModelPreferenceDrafts(
  provider: ManagedProvider,
  onReadStored: () => Promise<readonly DesktopModelOption[]>
) {
  const [edits, setEdits] = useState<ReadonlyMap<string, Partial<ModelPreferenceState>>>(new Map());
  const [readBack, setReadBack] = useState<ReadonlyMap<string, StoredRead>>(new Map());
  const latestModels = useRef(provider.models);
  latestModels.current = provider.models;
  const rowProvider = (row: ManagedModel) => row.provider ?? provider.id;
  const rowKey = (row: ManagedModel) => modelKey(rowProvider(row), row.model);
  const readOf = (row: ManagedModel, stored = readBack): StoredFields | undefined => {
    const read = stored.get(rowKey(row));
    return read && read.source === row.source ? read.fields : undefined;
  };
  const baselineOf = (row: ManagedModel, stored = readBack) => ({ ...row.saved, ...readOf(row, stored) });
  const stateOf = (row: ManagedModel, stored = readBack): ModelPreferenceState => {
    const base = baselineOf(row, stored);
    const draft = edits.get(rowKey(row));
    return {
      shown: draft?.shown ?? base.shown ?? row.saved.shown,
      favorite: draft?.favorite ?? base.favorite ?? row.saved.favorite,
    };
  };
  const byProvider = (models: readonly ManagedModel[]) => {
    const groups = new Map<string, ManagedModel[]>();
    for (const row of models) {
      const pid = rowProvider(row);
      const list = groups.get(pid);
      if (list) list.push(row);
      else groups.set(pid, [row]);
    }
    return groups;
  };
  /** Per provider, the changes that differ from what is stored; a field not confirmed is written again. */
  const pendingChanges = (stored = readBack, models = provider.models) => {
    const groups: ProviderModelPreferenceChanges[] = [];
    for (const [pid, groupModels] of byProvider(models)) {
      const draft = new Map(groupModels.map((row) => [row.model, stateOf(row, stored)]));
      const saved = new Map(
        groupModels.map((row) => {
          const base = baselineOf(row, stored);
          const next = stateOf(row, stored);
          return [row.model, { shown: base.shown ?? !next.shown, favorite: base.favorite ?? !next.favorite }];
        })
      );
      const groupChanges = modelPreferenceChanges(saved, draft);
      if (groupChanges.length > 0) groups.push({ provider: pid, changes: groupChanges });
    }
    return groups;
  };
  const edit = (targets: readonly ManagedModel[], patch: Partial<ModelPreferenceState>) =>
    setEdits((current) => {
      const next = new Map(current);
      for (const row of targets) {
        const key = rowKey(row);
        const base = baselineOf(row);
        const draft = { ...current.get(key), ...patch };
        if (patch.shown === base.shown) delete draft.shown;
        if (patch.favorite === base.favorite) delete draft.favorite;
        next.set(key, draft);
      }
      return next;
    });
  /** Reads the stored state back into the baseline: every row the read answers, and each field `groups` wrote that it
   *  does not (a failed read, a provider missing from a partial answer, a custom provider's hidden flag) as not confirmed. */
  const readStored = async (groups: readonly ProviderModelPreferenceChanges[]) => {
    let rows: readonly DesktopModelOption[] = [];
    try {
      rows = await onReadStored();
    } catch {
      // Nothing is confirmed.
    }
    // The rows as they are now: a catalog read that landed during the save is older than this read-back.
    const next = new Map(readBack);
    for (const row of latestModels.current) {
      const key = rowKey(row);
      const found = rows.find((option) => option.provider === rowProvider(row) && option.model === row.model);
      const written = groups
        .find((group) => group.provider === rowProvider(row))
        ?.changes.find((change) => change.model === row.model);
      const fields: StoredFields = { ...readOf(row, next) };
      if (found) fields.favorite = found.favorite === true;
      else if (written?.favorite !== undefined) fields.favorite = null;
      // A model with no stored choice keeps the family limit's default; a custom provider's flag is not on its row.
      if (found && !provider.custom)
        fields.shown = found.savedHidden === undefined ? row.saved.shown : !found.savedHidden;
      else if (written?.hidden !== undefined) fields.shown = null;
      next.set(key, { fields, source: row.source });
    }
    setReadBack(next);
    return next;
  };
  return {
    latestModels,
    rowProvider,
    rowKey,
    baselineOf,
    stateOf,
    modelsByProvider: byProvider(provider.models),
    pendingChanges,
    edit,
    readStored,
  };
}

/** The rejected Save's models by the newest stored state the card has: saved, not saved, or not confirmed. */
function RejectedSaveNotice({
  rejected,
  storedOf,
  nameOf,
  saving,
  onCheckAgain,
}: {
  rejected: RejectedSave;
  storedOf(provider: string, model: string): StoredFields | undefined;
  nameOf(provider: string, model: string): string;
  saving: boolean;
  onCheckAgain(): void;
}) {
  const outcomes = { saved: [] as string[], unsaved: [] as string[], unknown: [] as string[] };
  for (const group of rejected.groups) {
    for (const change of group.changes) {
      const stored = storedOf(group.provider, change.model);
      const fields = [
        ...(change.hidden === undefined ? [] : [[stored?.shown, !change.hidden] as const]),
        ...(change.favorite === undefined ? [] : [[stored?.favorite, change.favorite] as const]),
      ];
      let outcome: keyof typeof outcomes = 'unsaved';
      if (fields.some(([value]) => value == null)) outcome = 'unknown';
      else if (fields.every(([value, written]) => value === written)) outcome = 'saved';
      outcomes[outcome].push(nameOf(group.provider, change.model));
    }
  }
  const savedList = outcomes.saved.length > 0 && t('Saved: {{models}}.', { models: outcomes.saved.join(', ') });
  const unsavedList =
    outcomes.unsaved.length > 0 && t('Not saved: {{models}}.', { models: outcomes.unsaved.join(', ') });
  const unknownList =
    outcomes.unknown.length > 0 && t('Not confirmed: {{models}}.', { models: outcomes.unknown.join(', ') });
  let summary: string | undefined = savedList || undefined;
  if (unknownList) summary = t("Couldn't confirm which changes were saved.");
  else if (savedList && unsavedList) summary = t('Only some changes were saved.');
  return (
    <ErrorNotice
      error={errorMessage(rejected.reason)}
      role={unsavedList || unknownList ? 'alert' : 'status'}
      summary={summary}
      recovery={
        unsavedList || unknownList ? [savedList, unsavedList, unknownList].filter(Boolean).join(' ') : undefined
      }
      action={
        unknownList && (
          <button type="button" disabled={saving} onClick={onCheckAgain}>
            {t('Check again')}
          </button>
        )
      }
    />
  );
}

function ModelRow({
  row,
  state,
  inUse,
  saving,
  visibilityLocked,
  onEdit,
}: {
  row: ManagedModel;
  state: ModelPreferenceState;
  inUse: boolean;
  saving: boolean;
  visibilityLocked?: boolean;
  onEdit(patch: Partial<ModelPreferenceState>): void;
}) {
  return (
    <li className="model-mgmt-row" data-model-row={row.model} data-shown={state.shown ? 'true' : 'false'}>
      <input
        type="checkbox"
        checked={state.shown}
        disabled={saving || visibilityLocked}
        aria-label={t('Show {{name}} in /model', { name: row.name })}
        onChange={(event) => onEdit({ shown: event.target.checked })}
      />
      <span className="model-mgmt-main">
        <span className="model-mgmt-name">{row.name}</span>
        {row.name !== row.model && <code className="model-mgmt-id">{row.model}</code>}
      </span>
      <span className="model-mgmt-badges">
        {inUse && (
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
        onClick={() => onEdit({ favorite: !state.favorite })}
      >
        <Star size={16} aria-hidden="true" />
      </button>
    </li>
  );
}

/** The provider's card over the list (settings detail dialog). Save writes each provider whose models differ from what
 *  is stored, one call per provider. When a write is rejected, the stored state is read back and the card says which
 *  models are saved, not saved, or not confirmed, keeping every edit; the next Save writes only what still differs or
 *  is not confirmed. X / Cancel discard what is not saved. */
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
  onReadStored,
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
  /** Saves one provider's share of the pending changes; the card writes each provider in turn. */
  onSave(group: ProviderModelPreferenceChanges): Promise<void>;
  /** Reads the catalog once, each row with the preferences stored when the core answered. */
  onReadStored(): Promise<readonly DesktopModelOption[]>;
  onClose(): void;
}) {
  const titleId = useId();
  const [query, setQuery] = useState('');
  const [filter, setFilter] = useState<ModelFilter>('all');
  const [limit, setLimit] = useState(PAGE_SIZE);
  const [saving, setSaving] = useState(false);
  const [rejected, setRejected] = useState<RejectedSave | null>(null);
  const drafts = useModelPreferenceDrafts(provider, onReadStored);
  const { rowKey, stateOf, modelsByProvider, edit } = drafts;
  const isInUse = (row: ManagedModel) =>
    Boolean(inUse) && row.model === inUse && (!inUseProvider || drafts.rowProvider(row) === inUseProvider);
  const changesByProvider = drafts.pendingChanges();
  const rowOf = (pid: string, model: string) => modelsByProvider.get(pid)?.find((row) => row.model === model);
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
  const save = async () => {
    const groups = changesByProvider;
    setSaving(true);
    setRejected(null);
    try {
      for (const group of groups) await onSave(group);
    } catch (reason) {
      await drafts.readStored(groups);
      setRejected({ groups, reason });
      setSaving(false);
      return;
    }
    onClose();
    setSaving(false);
  };
  const checkAgain = async () => {
    if (!rejected) return;
    setSaving(true);
    const stored = await drafts.readStored(rejected.groups);
    setSaving(false);
    if (drafts.pendingChanges(stored, drafts.latestModels.current).length === 0) onClose();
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
              <OpenSelect
                className="settings-select model-mgmt-filter"
                ariaLabel={t('Filter')}
                value={filter}
                options={FILTERS.map(([value, label]) => ({ value, label: t(label) }))}
                onChange={(next) => {
                  const picked = FILTERS.find(([value]) => value === next);
                  if (!picked) return;
                  setFilter(picked[0]);
                  setLimit(PAGE_SIZE);
                }}
              />
              <ActionButton disabled={refreshing || saving} onClick={onRefresh}>
                <RefreshCw size={14} aria-hidden="true" />
                {t('Refresh models')}
              </ActionButton>
            </div>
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
                <b className={!needle && provider.loading ? 'mx-loading-delayed' : undefined}>{emptyText}</b>
                {needle && <ActionButton onClick={() => setQuery('')}>{t('Clear search')}</ActionButton>}
              </div>
            )
          ) : (
            <ul className="model-mgmt-list">
              {rows.slice(0, limit).map((row) => (
                <ModelRow
                  key={rowKey(row)}
                  row={row}
                  state={stateOf(row)}
                  inUse={isInUse(row)}
                  saving={saving}
                  visibilityLocked={provider.clientManagedVisibility}
                  onEdit={(patch) => edit([row], patch)}
                />
              ))}
            </ul>
          )}
          {rows.length > limit && (
            <div className="model-mgmt-more">
              <ActionButton onClick={() => setLimit(rows.length)}>
                {t('Show {{count}} more', { count: rows.length - limit })}
              </ActionButton>
            </div>
          )}
          {rejected && (
            <RejectedSaveNotice
              rejected={rejected}
              storedOf={(pid, model) => {
                const row = rowOf(pid, model);
                return row ? drafts.baselineOf(row) : undefined;
              }}
              nameOf={(pid, model) => rowOf(pid, model)?.name ?? model}
              saving={saving}
              onCheckAgain={() => void checkAgain()}
            />
          )}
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

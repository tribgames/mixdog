import { Check, Info, Plus, Search, X } from 'lucide-react';
import { type RefObject, useCallback, useEffect, useMemo, useRef, useState } from 'react';

import type { DesktopModelOption } from '../shared/contract';
import { t } from './i18n';
import { ErrorNotice, errorWithKind } from './ErrorNotice';
import { PaneSurfaceGate } from './PaneSurfaceGate';
import {
  elementMenuPoint,
  isContextMenuKey,
  pointerMenuPoint,
  ScmContextMenu,
  type ScmContextMenuState,
} from './ScmContextMenu';
import type { ModelPreferenceChange } from './model-visibility';
import { record } from './record-utils';
import {
  agentServiceProvider,
  modelDisplayName,
  modelOptionDescription,
  ProviderIcon,
  providerDisplayName,
  providerDisplayRank,
} from './provider-display';
import type { RecordValue } from './desktop-types';
import { emptyStateHost } from './empty-state-host';
import { PeakBadge } from './PeakBadge';

const RECENT_MODELS_KEY = 'mixdog.desktop-recent-models';
const RECENT_MODELS_LIMIT = 7;
// A drilled catalog can unmount between choices; acknowledgement order must
// not rewind recents across catalog instances.
let latestModelChoice = 0;

function providerSetupEntries(value: unknown): Array<RecordValue & { group: 'api' | 'oauth' | 'local' }> {
  const setup = record(value);
  return (['api', 'oauth', 'local'] as const).flatMap((group) => {
    const entries = setup[group];
    return Array.isArray(entries)
      ? entries.map(record).map((entry) => ({ ...entry, group }) as RecordValue & { group: typeof group })
      : [];
  });
}

/** Resolve generated provider ids to their setup names. */
export function customProviderDisplayNames(providerSetup: unknown): Record<string, string> {
  if (providerSetup == null) return {};
  const names: Record<string, string> = {};
  for (const entry of providerSetupEntries(providerSetup)) {
    const id = String(entry.id || entry.provider || '').trim();
    const name = String(entry.name || entry.label || '').trim();
    if (id && name) names[id] = name;
  }
  return names;
}

/** Provider names: setup names win, then the name carried on catalog rows
 *  (usable before/without the setup load). Custom providers only. */
export function catalogProviderNames(
  models: ReadonlyArray<{ provider: string; providerName?: string }> | null | undefined,
  setupNames?: Record<string, string>
): Record<string, string> {
  const names: Record<string, string> = {};
  for (const model of models || []) {
    if (model.provider.startsWith('custom-') && model.providerName) names[model.provider] = model.providerName;
  }
  return { ...names, ...setupNames };
}

/** Setup names apply only to custom providers; built-ins keep curated labels. */
export function resolveProviderDisplayName(id: string, providerNames?: Record<string, string>): string {
  return (id.startsWith('custom-') && providerNames?.[id]) || providerDisplayName(id);
}

/** Whether a setup entry can run its models: signed in, keyed, or detected. */
function providerEntryUsable(provider: RecordValue, providerSetup: unknown): boolean {
  if (record(providerSetup).managedByClient === true) return provider.usable === true;
  if (provider.custom === true) {
    // An invalid stored config (`usable: false` + configError) cannot run.
    if (provider.usable === false || provider.configError) return false;
    return provider.enabled !== false && (provider.authenticated !== false || provider.auth === 'none');
  }
  return provider.group === 'local'
    ? provider.detected === true && provider.enabled === true
    : provider.authenticated === true;
}

/** Setup entries of the connected providers, in setup order (oauth/api/local
 *  groups as stored). */
export function connectedProviderEntries(
  providerSetup: unknown
): Array<RecordValue & { group: 'api' | 'oauth' | 'local' }> {
  return providerSetupEntries(providerSetup).filter((entry) => providerEntryUsable(entry, providerSetup));
}

/** A connected provider's failed model list as ErrorNotice reads it (the
 *  daemon's `catalogError`: message + provider-kind descriptor). */
export function providerCatalogFailure(entry: RecordValue): unknown {
  const failure = record(entry.catalogError);
  return typeof failure.message === 'string' && failure.message
    ? errorWithKind(failure.message, failure.errorKind)
    : null;
}

export function filterConfiguredModels(
  models: DesktopModelOption[],
  providerSetup: unknown,
  providerSetupError = ''
): DesktopModelOption[] {
  if (providerSetup == null || providerSetupError) return models;
  const entries = providerSetupEntries(providerSetup);
  return models.filter((model) => {
    // An external agent is no provider of the setup: the core lists its models only while it can run them.
    if (agentEntry(model)) return true;
    const provider = entries.find((entry) => String(entry.id || entry.provider || '') === model.provider);
    if (!provider) return false;
    // Hidden by the effective row or by the model's own v2 override (a server
    // window receives the desktop's hidden models as overrides).
    const hidden =
      provider.custom === true &&
      ((Array.isArray(provider.models) &&
        provider.models.map(record).some((row) => row.id === model.model && row.hidden === true)) ||
        (Object.hasOwn(record(provider.modelOverrides), model.model) &&
          record(record(provider.modelOverrides)[model.model]).hidden === true));
    return !hidden && providerEntryUsable(provider, providerSetup);
  });
}

/** Touch surfaces raise the on-screen keyboard on focus. */
function coarsePointer(): boolean {
  try {
    return window.matchMedia?.('(pointer: coarse)').matches ?? false;
  } catch {
    return false;
  }
}

function modelRowKey(option: DesktopModelOption, scope = ''): string {
  return `${scope}model:${option.provider}:${option.model}`;
}

function readRecentModelKeys(): string[] {
  try {
    const value = JSON.parse(window.localStorage.getItem(RECENT_MODELS_KEY) || '[]');
    return Array.isArray(value)
      ? value.filter((entry): entry is string => typeof entry === 'string').slice(0, RECENT_MODELS_LIMIT)
      : [];
  } catch {
    return [];
  }
}

function writeRecentModelKeys(keys: string[]): void {
  try {
    window.localStorage.setItem(RECENT_MODELS_KEY, JSON.stringify(keys));
  } catch {
    // Selection still works when storage is unavailable.
  }
}

function emptyCatalogText(loading: boolean, hasQuery: boolean): string {
  if (loading) return t('Loading models…');
  return hasQuery ? t('No matching models.') : t('No connected provider models.');
}

/** An external agent's entry: it runs its own loop instead of a provider's model. */
function agentEntry(option: DesktopModelOption): boolean {
  return option.runner === 'acp';
}

function rowModelName(option: DesktopModelOption): string {
  return modelDisplayName(option.model, option.provider, option.display);
}

/** Where an agent's group stands: below the OAuth group of the same service, else below the last OAuth group. */
function agentGroupIndex(entries: Array<[string, DesktopModelOption[]]>, provider: string): number {
  const sibling = entries.findIndex(([id]) => id === agentServiceProvider(provider));
  if (sibling >= 0) return sibling + 1;
  return entries.reduce((index, [id], at) => (id.endsWith('-oauth') ? at + 1 : index), 0);
}

function sortedProviderEntries(
  models: DesktopModelOption[],
  resolveProviderLabel: (id: string) => string
): Array<[string, DesktopModelOption[]]> {
  const entries = new Map<string, DesktopModelOption[]>();
  // The presets an agent runs for one service are one agent: their rows are one group, under the first preset's
  // provider.
  const agentGroups = new Map<string, string>();
  for (const option of models) {
    let key = option.provider;
    if (agentEntry(option)) {
      const service = agentServiceProvider(option.provider) ?? option.provider;
      key = agentGroups.get(service) ?? option.provider;
      agentGroups.set(service, key);
    }
    const options = entries.get(key) || [];
    options.push(option);
    entries.set(key, options);
  }
  const sorted = [...entries].sort(
    ([left], [right]) =>
      providerDisplayRank(left) - providerDisplayRank(right) ||
      resolveProviderLabel(left).localeCompare(resolveProviderLabel(right)) ||
      left.localeCompare(right)
  );
  const providers = sorted.filter(([, options]) => !agentEntry(options[0]));
  for (const group of sorted.filter(([, options]) => agentEntry(options[0]))) {
    providers.splice(agentGroupIndex(providers, group[0]), 0, group);
  }
  return providers;
}

function selectCatalogGroups(
  providerEntries: Array<[string, DesktopModelOption[]]>,
  models: DesktopModelOption[],
  recentModelKeys: string[],
  matchesQuery: (option: DesktopModelOption) => boolean
) {
  const favoriteModels = providerEntries.flatMap(([, options]) =>
    options.filter((option) => option.favorite === true && matchesQuery(option))
  );
  const visibleProviderEntries = providerEntries
    .map(
      ([entryProvider, options]) =>
        [entryProvider, options.filter((option) => option.favorite !== true && matchesQuery(option))] as const
    )
    .filter(([, options]) => options.length > 0);
  const recentModels = recentModelKeys.flatMap((key) => {
    const option = models.find((entry) => modelRowKey(entry) === key);
    return option && matchesQuery(option) ? [option] : [];
  });
  const renderedKeys = [
    ...favoriteModels.map((option) => modelRowKey(option, 'favorite:')),
    ...recentModels.map((option) => modelRowKey(option, 'recent:')),
    ...visibleProviderEntries.flatMap(([, options]) => options.map((option) => modelRowKey(option))),
  ];
  return { favoriteModels, recentModels, visibleProviderEntries, renderedKeys };
}

function useModelListNavigation(
  dialog: RefObject<HTMLElement | null>,
  activeRowKey: string,
  setActiveRowKey: (key: string) => void
) {
  const listOptions = () =>
    Array.from(dialog.current?.querySelectorAll<HTMLButtonElement>('.model-list [role="option"]') || []);
  const focusRow = (index: number) => {
    const options = listOptions();
    const target = options[Math.max(0, Math.min(index, options.length - 1))];
    if (!target) return;
    setActiveRowKey(target.dataset.rowKey || '');
    target.focus({ preventScroll: true });
    target.scrollIntoView({ block: 'nearest' });
  };
  return (event: React.KeyboardEvent, fromSearch = false) => {
    if (event.key === 'Enter' && fromSearch && !event.nativeEvent.isComposing) {
      const target = listOptions().find((option) => option.dataset.rowKey === activeRowKey);
      if (target) {
        event.preventDefault();
        target.click();
      }
      return;
    }
    if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) return;
    const options = listOptions();
    if (!options.length) return;
    event.preventDefault();
    event.stopPropagation();
    if (event.key === 'Home') return focusRow(0);
    if (event.key === 'End') return focusRow(options.length - 1);
    if (fromSearch) {
      const initialized = options.findIndex((option) => option.dataset.rowKey === activeRowKey);
      if (initialized >= 0) return focusRow(initialized);
      return focusRow(event.key === 'ArrowDown' ? 0 : options.length - 1);
    }
    const current = options.indexOf(document.activeElement as HTMLButtonElement);
    focusRow(current + (event.key === 'ArrowDown' ? 1 : -1));
  };
}

function rowMenuItems(
  option: DesktopModelOption,
  inUse: boolean,
  onSetModelPreference:
    | ((option: DesktopModelOption, change: Omit<ModelPreferenceChange, 'model'>) => unknown)
    | undefined,
  onOpenModelManagement: ((provider?: string) => void) | undefined
): ScmContextMenuState['items'] {
  const items: ScmContextMenuState['items'] = [];
  if (onSetModelPreference) {
    items.push(
      {
        id: 'favorite',
        label: option.favorite ? t('Unfavorite model') : t('Favorite model'),
        onSelect: () => void onSetModelPreference(option, { favorite: option.favorite !== true }),
      },
      {
        id: 'hide',
        label: t('Hide from list'),
        disabled: inUse,
        title: inUse ? t('The model in use cannot be hidden.') : undefined,
        onSelect: () => void onSetModelPreference(option, { hidden: true }),
      }
    );
  }
  if (onOpenModelManagement) {
    items.push({
      id: 'manage',
      label: t('Open model management'),
      onSelect: () => onOpenModelManagement(option.provider),
    });
  }
  return items;
}

function ModelSearchBar({
  query,
  setQuery,
  search,
  onKeyDown,
  onOpenModelManagement,
  onOpenProviders,
}: {
  query: string;
  setQuery: (query: string) => void;
  search: RefObject<HTMLInputElement | null>;
  onKeyDown: (event: React.KeyboardEvent) => void;
  onOpenModelManagement?: (provider?: string) => void;
  onOpenProviders?: () => void;
}) {
  return (
    <div className="model-search-wrapper">
      <div className="model-search">
        <div className="model-search-container">
          <Search size={16} aria-hidden="true" />
          <input
            ref={search}
            type="text"
            value={query}
            placeholder={t('Search models…')}
            aria-label={t('Search models')}
            autoComplete="off"
            spellCheck={false}
            onInput={(event) => setQuery(event.currentTarget.value)}
            onKeyDown={onKeyDown}
          />
        </div>
        {query && (
          <button
            type="button"
            data-component="icon-button"
            onClick={() => {
              setQuery('');
              search.current?.focus();
            }}
            aria-label={t('Clear picker search')}
          >
            <X size={14} />
          </button>
        )}
      </div>
      {onOpenModelManagement && (
        <button
          type="button"
          className="model-provider-add model-management-open"
          aria-label={t('Open model management')}
          data-tooltip={t('Model management')}
          onClick={() => onOpenModelManagement()}
        >
          <Info size={16} aria-hidden="true" />
        </button>
      )}
      {onOpenProviders && (
        <button
          type="button"
          className="model-provider-add"
          aria-label={t('Add provider')}
          data-tooltip={t('Add provider')}
          onClick={onOpenProviders}
        >
          <Plus size={16} aria-hidden="true" />
        </button>
      )}
    </div>
  );
}

export function ModelCatalog({
  models,
  provider,
  model,
  providerNames,
  active = true,
  catalogLoaded = true,
  catalogRefreshing = false,
  catalogError = '',
  providerSetupError = '',
  onSelect,
  onOpenProviders,
  onOpenModelManagement,
  onSetModelPreference,
  onClose,
}: {
  models: DesktopModelOption[];
  provider: string;
  model: string;
  /** Setup-derived display names (custom providers), keyed by provider id. */
  providerNames?: Record<string, string>;
  active?: boolean;
  catalogLoaded?: boolean;
  catalogRefreshing?: boolean;
  catalogError?: string;
  providerSetupError?: string;
  onSelect(option: DesktopModelOption): unknown;
  onOpenProviders?: () => void;
  /** Opens Settings → Model management (the header's "i"); a row's menu names
   *  the provider whose card to open. */
  onOpenModelManagement?: (provider?: string) => void;
  /** Saves a favourite / hidden change through Model management's own path. */
  onSetModelPreference?: (option: DesktopModelOption, change: Omit<ModelPreferenceChange, 'model'>) => unknown;
  onClose(): void;
}) {
  const [query, setQuery] = useState('');
  const [rowMenu, setRowMenu] = useState<ScmContextMenuState | null>(null);
  const closeRowMenu = useCallback(() => setRowMenu(null), []);
  const [activeRowKey, setActiveRowKey] = useState('');
  const [recentModelKeys, setRecentModelKeys] = useState<string[]>(readRecentModelKeys);
  const dialog = useRef<HTMLElement>(null);
  const search = useRef<HTMLInputElement>(null);
  const modelList = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!active) {
      setQuery('');
      setRowMenu(null);
      return;
    }
    setRecentModelKeys(readRecentModelKeys());
    // Opening the list must not summon the keyboard on a phone: it covered
    // half the catalog before a single row was read. The field waits for a tap.
    if (!coarsePointer()) search.current?.focus({ preventScroll: true });
    modelList.current?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: 'center' });
  }, [active]);
  // A new filter starts the list at its top; opening keeps the selected row in view.
  const filteredBy = useRef(query);
  useEffect(() => {
    if (filteredBy.current === query) return;
    filteredBy.current = query;
    if (modelList.current) modelList.current.scrollTop = 0;
  }, [query]);

  const resolveProviderLabel = useCallback(
    (id: string) => resolveProviderDisplayName(id, providerNames),
    [providerNames]
  );
  const providerEntries = useMemo(
    () => sortedProviderEntries(models, resolveProviderLabel),
    [models, resolveProviderLabel]
  );
  const normalizedQuery = query.trim().toLocaleLowerCase();
  const matchesQuery = (option: DesktopModelOption) =>
    !normalizedQuery ||
    `${option.model} ${option.display} ${rowModelName(option)} ${modelOptionDescription(option)} ${resolveProviderLabel(option.provider)}`
      .toLocaleLowerCase()
      .includes(normalizedQuery);
  const { favoriteModels, recentModels, visibleProviderEntries, renderedKeys } = selectCatalogGroups(
    providerEntries,
    models,
    recentModelKeys,
    matchesQuery
  );

  // biome-ignore lint/correctness/useExhaustiveDependencies: the derived lists are recomputed each render; the primitive inputs (normalizedQuery, models, recentModelKeys) are the intended triggers.
  useEffect(() => {
    if (!active) return;
    const current = (option: DesktopModelOption) => option.provider === provider && option.model === model;
    const favorite = favoriteModels.find(current);
    if (favorite) {
      setActiveRowKey(modelRowKey(favorite, 'favorite:'));
      return;
    }
    const recent = recentModels.find(current);
    if (recent) {
      setActiveRowKey(modelRowKey(recent, 'recent:'));
      return;
    }
    const visibleModels = visibleProviderEntries.flatMap(([, options]) => options);
    const preferred =
      visibleModels.find((option) => option.provider === provider && option.model === model) || visibleModels[0];
    setActiveRowKey(preferred ? modelRowKey(preferred) : '');
  }, [active, model, normalizedQuery, models, provider, recentModelKeys]);

  const navigateRows = useModelListNavigation(dialog, activeRowKey, setActiveRowKey);
  const choose = async (option: DesktopModelOption) => {
    const token = ++latestModelChoice;
    // Selection owns this close, not the eventual persistence reply. A late
    // reply must never close a menu the user has opened in the meantime.
    onClose();
    try {
      const selected = await onSelect(option);
      if (selected === false || token !== latestModelChoice) return;
      const key = modelRowKey(option);
      const next = [key, ...readRecentModelKeys().filter((entry) => entry !== key)].slice(0, RECENT_MODELS_LIMIT);
      writeRecentModelKeys(next);
    } catch {
      // The mutation owner reports failure. Do not move the reopened list or
      // overwrite a newer choice's history while handling an old response.
    }
  };
  const openRowMenu = (
    option: DesktopModelOption,
    row: HTMLElement,
    rowKey: string,
    point: { x: number; y: number }
  ) => {
    if (!onSetModelPreference && !onOpenModelManagement) return;
    const inUse = option.provider === provider && option.model === model;
    const items = rowMenuItems(option, inUse, onSetModelPreference, onOpenModelManagement);
    // The menu hands focus back to whatever held it: the row, even when the
    // press that opened it never focused the button.
    row.focus({ preventScroll: true });
    setActiveRowKey(rowKey);
    setRowMenu({ label: rowModelName(option), ...point, items });
  };
  const renderModelOption = (option: DesktopModelOption, scope = '') => {
    const selected = option.provider === provider && option.model === model;
    const key = modelRowKey(option, scope);
    return (
      <button
        type="button"
        className="model-option-row"
        role="option"
        aria-selected={selected}
        key={key}
        data-row-key={key}
        data-active={activeRowKey === key}
        tabIndex={activeRowKey === key ? 0 : -1}
        onContextMenu={(event) => {
          event.preventDefault();
          openRowMenu(option, event.currentTarget, key, pointerMenuPoint(event));
        }}
        onKeyDown={(event) => {
          if (!isContextMenuKey(event)) return navigateRows(event);
          event.preventDefault();
          openRowMenu(option, event.currentTarget, key, elementMenuPoint(event.currentTarget));
        }}
        onMouseMove={() => setActiveRowKey(key)}
        onClick={() => void choose(option)}
      >
        <span className="model-row-copy">
          <span className="model-row-title">
            <strong>
              {rowModelName(option)}
              {(scope === 'recent:' || scope === 'favorite:') && (
                <span className="model-row-source">{` (${resolveProviderLabel(option.provider)})`}</span>
              )}
            </strong>
            {option.peak && <PeakBadge status={option.peak} />}
          </span>
        </span>
        {selected && (
          <span className="route-selection-check">
            <Check size={14} aria-hidden="true" />
          </span>
        )}
      </button>
    );
  };

  return (
    <section
      ref={dialog}
      className="model-catalog-panel"
      role="dialog"
      aria-modal="false"
      aria-label={t('Select model')}
      tabIndex={-1}
    >
      <div className="model-catalog-body">
        <PaneSurfaceGate ready={catalogLoaded || models.length > 0} label={t('Loading models…')}>
          <div className="model-catalog-list">
            <ModelSearchBar
              query={query}
              setQuery={setQuery}
              search={search}
              onKeyDown={(event) => navigateRows(event, true)}
              onOpenModelManagement={onOpenModelManagement}
              onOpenProviders={onOpenProviders}
            />
            <div
              ref={modelList}
              className="model-list"
              role="listbox"
              aria-label={t('Available models')}
              // A press of the wheel starts the browser's pan scrolling, which moves the list with the pointer.
              onMouseDown={(event) => {
                if (event.button === 1) event.preventDefault();
              }}
            >
              {catalogError && <ErrorNotice error={catalogError} role="status" />}
              {providerSetupError && (
                <p className="model-notice" role="status">
                  {t('Provider status is temporarily unavailable. Try again.')}
                </p>
              )}
              {renderedKeys.length === 0 && (
                <p className="model-empty mx-empty-state" ref={emptyStateHost}>
                  {emptyCatalogText(catalogRefreshing || !catalogLoaded, Boolean(normalizedQuery))}
                </p>
              )}
              {favoriteModels.length > 0 && (
                <section className="model-group model-group--favorites">
                  <h3>{t('Favorites')}</h3>
                  <div className="model-items">
                    {favoriteModels.map((option) => renderModelOption(option, 'favorite:'))}
                  </div>
                </section>
              )}
              {recentModels.length > 0 && (
                <section className="model-group model-group--recent">
                  <h3>{t('Recent')}</h3>
                  <div className="model-items">
                    {recentModels.map((option) => renderModelOption(option, 'recent:'))}
                  </div>
                </section>
              )}
              {visibleProviderEntries.map(([entryProvider, options]) => (
                <section className="model-group model-group--provider" key={entryProvider}>
                  <h3>
                    <span className="model-provider-heading">
                      <ProviderIcon provider={entryProvider} />
                      <span>{resolveProviderLabel(entryProvider)}</span>
                    </span>
                  </h3>
                  <div className="model-items">{options.map((option) => renderModelOption(option))}</div>
                </section>
              ))}
            </div>
          </div>
        </PaneSurfaceGate>
      </div>
      <ScmContextMenu state={rowMenu} onClose={closeRowMenu} />
    </section>
  );
}

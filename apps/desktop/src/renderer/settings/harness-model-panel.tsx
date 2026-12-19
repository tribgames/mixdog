import { ChevronRight, TriangleAlert } from 'lucide-react';
import { type KeyboardEvent, type ReactNode, useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';

import { OpenSelect } from '../OpenSelect';
import { t } from '../i18n';
import { providerDisplayName } from '../provider-display';
import { record } from '../record-utils';
import { subscribeSetupChanges } from '../setup-change-refresh';
import { useSidebarReferences } from '../sidebar-reference-cache';
import { agentRosterOf } from '../workflows-agent-rows';
import { ActionButton, CompactSwitch, Group, ListEmpty, SettingsConfirmDialog } from './capability-controls';
import { label as entryLabel, type PanelContext, rows } from './capability-data';
import { HarnessAddButton, HarnessModalDialog, HarnessPageShell } from './harness-shared';
import { type HarnessController, type HarnessMutationOutcome, useHarnessController } from './harness-state';
import { badgeFileFor, type HarnessCatalogModel, useHarnessModelCatalog } from './harness-system-panel';
import {
  applyBlockOrder,
  HARNESS_MODEL_RULE_ROLES,
  type InstructionFile,
  type ModelRuleDraft,
  type ModelRulePreview,
  type ModelRuleRoute,
  type ModelRuleTarget,
  toHarnessSlug,
} from './harness-types';
import { InstructionBadges } from './instruction-editor';
import './harness-panels-core.css';

const PREVIEW_DEBOUNCE_MS = 250;
/** The menus' "all" entry; a stored list never holds an empty value. */
const ANY = '';
const PATTERN_EXAMPLE = 'gpt-6.3*';
const AGENT_REFERENCE_KEYS = ['agents'] as const;

interface PickerOption {
  value: string;
  label: string;
  description?: string;
  groupLabel?: string;
}

interface ModelRuleFormValue {
  label: string;
  provider: string[];
  model: string[];
  language: string[];
  role: string[];
  body: string;
}

interface ModelRuleEditState {
  id: string;
  shipped: boolean;
  draft: ModelRuleFormValue;
  base: ModelRuleFormValue;
  baseRevision: string;
  conflictFrom: string | null;
}

/** No roles means every role; legacy `worker` is `agent`. */
export function normalizeModelRuleRoles(roles?: readonly string[]): string[] {
  if (!roles?.length) return [...HARNESS_MODEL_RULE_ROLES];
  const mapped = new Set(roles.map((role) => (role === 'worker' ? 'agent' : role)));
  return HARNESS_MODEL_RULE_ROLES.filter((role) => mapped.has(role));
}

const MODEL_ID_FOLDS = [
  /@[^\n\r\u2028\u2029]*$/,
  /-v[0-9]+:[0-9]+$/,
  /:[^/]*$/,
  /-v[0-9]+$/,
  /-[0-9]{8}$/,
  /-thinking$/,
];

/** The core's folded model id (`model_family_id`): lower-cased, `.` as `-`, the routing prefix and the date,
 *  Bedrock and variant suffixes dropped (`us.anthropic.claude-opus-5-5-v1:0` → `claude-opus-5-5`). */
function foldedModelId(model: string): string {
  const folded = model.trim().toLowerCase().replaceAll('.', '-');
  const claude = folded.indexOf('claude-');
  let id = claude >= 0 ? folded.slice(claude) : folded.slice(folded.lastIndexOf('/') + 1);
  for (const fold of MODEL_ID_FOLDS) id = id.replace(fold, '');
  return id;
}

/** The folded-id prefix a family entry (`<family>*`) stands for: the leading words, with the version numbers
 *  after a lone word (`anthropic/claude-opus-5.5` → `claude-opus`, `openai/gpt-6.3-mini` → `gpt-6-3`). */
export function modelFamilyOf(model: string): string {
  const parts = foldedModelId(model).split('-');
  let end = 0;
  while (end < parts.length && /^[a-z]+$/.test(parts[end])) end += 1;
  if (end === 0) return parts[0];
  if (end === 1) while (end < parts.length && /^[0-9]+$/.test(parts[end])) end += 1;
  return parts.slice(0, end).join('-');
}

function sameStringList(left: readonly string[], right: readonly string[]): boolean {
  return left.length === right.length && left.every((value, index) => value === right[index]);
}

function toggleIn(list: readonly string[], value: string): string[] {
  return list.includes(value) ? list.filter((entry) => entry !== value) : [...list, value];
}

function roleDisplayLabel(role: string): string {
  switch (role) {
    case 'lead':
      return t('Model rule: Lead');
    case 'mixy':
      return 'Mixy';
    case 'bot':
      return t('Bot');
    case 'agent':
      return t('Agent');
    default:
      return role;
  }
}

function roleSummary(roles: readonly string[]): string {
  if (roles.length === HARNESS_MODEL_RULE_ROLES.length) return t('All roles');
  if (roles.length === 0) return t('No roles');
  return roles.map(roleDisplayLabel).join(' · ');
}

function firstAndMore(names: readonly string[], all: string): string {
  if (names.length === 0) return all;
  if (names.length === 1) return names[0];
  return t('{{first}} and {{rest}} more', { first: names[0], rest: names.length - 1 });
}

function formValueFromFile(file: InstructionFile): ModelRuleFormValue {
  return {
    label: file.label || '',
    provider: [...(file.provider ?? [])],
    model: [...(file.model ?? [])],
    language: [...(file.language ?? [])],
    role: normalizeModelRuleRoles(file.role),
    body: file.body,
  };
}

function editStateFromFile(file: InstructionFile): ModelRuleEditState {
  const value = formValueFromFile(file);
  return {
    id: file.id,
    shipped: file.shipped === true,
    draft: value,
    base: value,
    baseRevision: file.revision,
    conflictFrom: null,
  };
}

function isFormDirty(draft: ModelRuleFormValue, base: ModelRuleFormValue): boolean {
  return (
    draft.label.trim() !== base.label.trim() ||
    !sameStringList(draft.provider, base.provider) ||
    !sameStringList(draft.model, base.model) ||
    !sameStringList(draft.language, base.language) ||
    !sameStringList(draft.role, base.role) ||
    draft.body.trim() !== base.body.trim()
  );
}

function draftFromForm(id: string, value: ModelRuleFormValue, expectedRevision: string): ModelRuleDraft {
  return {
    id,
    label: value.label.trim(),
    provider: value.provider,
    model: value.model,
    language: value.language,
    role: value.role,
    body: value.body,
    expectedRevision,
  };
}

/** A title with no Latin letters or digits (Korean) has no slug: the id falls back to a time stamp. */
function uniqueRuleId(label: string, existingIds: ReadonlySet<string>): string {
  const base = toHarnessSlug(label) || `rule-${Date.now().toString(36)}`;
  if (!existingIds.has(base)) return base;
  let suffix = 2;
  while (existingIds.has(`${base}-${suffix}`)) suffix += 1;
  return `${base}-${suffix}`;
}

function newRuleForm(): ModelRuleFormValue {
  return { label: '', provider: [], model: [], language: [], role: [...HARNESS_MODEL_RULE_ROLES], body: '' };
}

function targetKey(value: Pick<ModelRuleFormValue, keyof ModelRuleTarget>): string {
  const target: ModelRuleTarget = {
    provider: value.provider,
    model: value.model,
    role: value.role,
    language: value.language,
  };
  return JSON.stringify(target);
}

type PreviewFetch = HarnessController['previewModelRuleMatches'];

/** The dialog's live reach, re-read a moment after the target stops changing. */
function useDebouncedRulePreview(fetchPreview: PreviewFetch, key: string | null): ModelRulePreview | null {
  const [preview, setPreview] = useState<ModelRulePreview | null>(null);
  useEffect(() => {
    if (key === null) {
      setPreview(null);
      return undefined;
    }
    let current = true;
    const timer = window.setTimeout(() => {
      fetchPreview(JSON.parse(key) as ModelRuleTarget).then(
        (next) => {
          if (current) setPreview(next);
        },
        () => {
          if (current) setPreview(null);
        }
      );
    }, PREVIEW_DEBOUNCE_MS);
    return () => {
      current = false;
      window.clearTimeout(timer);
    };
  }, [fetchPreview, key]);
  return preview;
}

/** One read per distinct rule target, kept until the configured providers or models change. */
function useRulePreviews(
  fetchPreview: PreviewFetch,
  keys: readonly string[],
  generation: unknown
): ReadonlyMap<string, ModelRulePreview | null> {
  const [cache, setCache] = useState<{ generation: unknown; map: ReadonlyMap<string, ModelRulePreview | null> }>(
    () => ({ generation, map: new Map() })
  );
  const requested = useRef<{ generation: unknown; keys: Set<string> }>({ generation, keys: new Set() });

  useEffect(() => {
    if (requested.current.generation !== generation) requested.current = { generation, keys: new Set() };
    const round = requested.current;
    for (const key of keys) {
      if (round.keys.has(key)) continue;
      round.keys.add(key);
      void fetchPreview(JSON.parse(key) as ModelRuleTarget)
        .catch(() => null)
        .then((preview) => {
          if (requested.current !== round) return;
          setCache((previous) => {
            const map = new Map(previous.generation === generation ? previous.map : []);
            map.set(key, preview);
            return { generation, map };
          });
        });
    }
  }, [fetchPreview, generation, keys]);

  return cache.generation === generation ? cache.map : new Map();
}

/** A one-word status; `title` keeps the full explanation for hover. */
function Warning({ children, icon = false, title }: { children: ReactNode; icon?: boolean; title?: string }) {
  return (
    <span className="harness-core-warning" title={title}>
      {icon && <TriangleAlert aria-hidden="true" size={12} />}
      {children}
    </span>
  );
}

function NoMatch() {
  return (
    <Warning icon title={t('No configured model matches')}>
      {t('Model rule: No match')}
    </Warning>
  );
}

function joinNodes(nodes: readonly ReactNode[], separator: string): ReactNode[] {
  return nodes.flatMap((node, index) => (index === 0 ? [node] : [separator, node]));
}

function StaleValue({ text, title }: { text: string; title: string }) {
  return (
    <>
      <s>{text}</s> <Warning title={title}>{t('Model rule: Not configured')}</Warning>
    </>
  );
}

/** Who a reached route serves: the Lead, a bot or Mixy by its name, an agent by its display name. */
function routeLabel(route: ModelRuleRoute, names: NameLookup): string {
  if (route.role === 'lead') return t('Model rule: Lead');
  const fromRoster = route.agentId ? names.agent(route.agentId) : '';
  const named = route.role === 'agent' ? fromRoster || route.name : route.name || fromRoster;
  return named || route.agentId || roleDisplayLabel(route.role);
}

interface NameLookup {
  provider: (id: string) => string;
  language: (id: string) => string;
  /** An agent's display name; '' while the roster does not have it. */
  agent: (id: string) => string;
}

function RuleTargetLine({
  value,
  preview,
  names,
}: {
  value: Pick<ModelRuleFormValue, 'provider' | 'model'>;
  preview: ModelRulePreview | null | undefined;
  names: NameLookup;
}) {
  const staleProviders = new Set(preview?.staleProviders);
  const staleModels = new Set(preview?.staleModels);
  const providers = value.provider.length
    ? joinNodes(
        value.provider.map((id) =>
          staleProviders.has(id) ? (
            <StaleValue key={id} text={names.provider(id)} title={t('Provider not configured')} />
          ) : (
            names.provider(id)
          )
        ),
        ', '
      )
    : [t('All providers')];
  const models = value.model.length
    ? joinNodes(
        value.model.map((id) =>
          staleModels.has(id) ? <StaleValue key={id} text={id} title={t('Model not configured')} /> : id
        ),
        ', '
      )
    : [t('All models')];
  return (
    <span className="harness-core-rule-line harness-core-rule-target">
      {providers} · {models}
    </span>
  );
}

function RuleScopeLine({
  value,
  preview,
  names,
}: {
  value: Pick<ModelRuleFormValue, 'role' | 'language'>;
  preview: ModelRulePreview | null | undefined;
  names: NameLookup;
}) {
  const languages = firstAndMore(value.language.map(names.language), '');
  const scope = [roleSummary(value.role), ...(languages ? [languages] : [])].join(' · ');
  let reach: ReactNode = null;
  if (preview) {
    reach =
      preview.count > 0 ? (
        <span title={t('Applies to {{count}} routes', { count: preview.count })}>
          {t('{{count}} routes', { count: preview.count })}
        </span>
      ) : (
        <NoMatch />
      );
  }
  return (
    <span className="harness-core-rule-line harness-core-rule-scope">
      {scope}
      {reach && <> · {reach}</>}
    </span>
  );
}

function ModelPatternEntry({ onAdd }: { onAdd: (pattern: string) => void }) {
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState('');
  const [error, setError] = useState('');
  const inputRef = useRef<HTMLInputElement>(null);
  const openerRef = useRef<HTMLButtonElement>(null);
  const returnFocus = useRef(false);

  useEffect(() => {
    if (editing) inputRef.current?.focus();
    else if (returnFocus.current) openerRef.current?.focus();
    returnFocus.current = false;
  }, [editing]);

  const leave = () => {
    returnFocus.current = true;
    setDraft('');
    setError('');
    setEditing(false);
  };

  const submit = () => {
    const pattern = draft.trim();
    if (!pattern) return;
    if (pattern.slice(0, -1).includes('*')) {
      setError(t('Use * only at the end.'));
      return;
    }
    onAdd(pattern);
    leave();
  };

  // The menu's own keys (type-ahead, Enter picks the active option) stay out of this row.
  const keepKeys = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key === 'Tab' || (event.key === 'Escape' && !editing)) return;
    event.stopPropagation();
  };

  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: only shields its input and button from the menu's key handling.
    <div className="harness-core-pattern" onKeyDown={keepKeys}>
      {/* biome-ignore lint/a11y/useSemanticElements: <hr> default border/margin would change the styling. */}
      <div className="usage-menu-separator" role="separator" />
      {editing ? (
        <>
          <div className="harness-core-pattern-row">
            <input
              ref={inputRef}
              type="text"
              name="model-rule-pattern"
              className="harness-input"
              aria-label={t('Model pattern')}
              aria-invalid={Boolean(error)}
              placeholder={PATTERN_EXAMPLE}
              autoComplete="off"
              spellCheck={false}
              value={draft}
              onChange={(event) => {
                setDraft(event.currentTarget.value);
                setError('');
              }}
              onKeyDown={(event) => {
                if (event.key === 'Enter') {
                  event.preventDefault();
                  submit();
                } else if (event.key === 'Escape') {
                  event.preventDefault();
                  leave();
                }
              }}
            />
            <button type="button" className="settings-action" onClick={submit}>
              {t('Add')}
            </button>
          </div>
          {error && (
            <p className="harness-field-error harness-core-pattern-error" role="alert">
              {error}
            </p>
          )}
        </>
      ) : (
        <button ref={openerRef} type="button" className="mx-menu-item" onClick={() => setEditing(true)}>
          <span>{t('Enter a pattern…')}</span>
        </button>
      )}
    </div>
  );
}

/** Stored values the menu does not otherwise list, kept as checked options. */
function storedExtras(
  stored: readonly string[],
  listed: ReadonlySet<string>,
  stale: ReadonlySet<string>,
  staleLabel: string,
  labelOf: (value: string) => string
): PickerOption[] {
  const extra = stored.filter((value) => !listed.has(value));
  const staleOnes = extra.filter((value) => stale.has(value));
  const others = extra.filter((value) => !stale.has(value));
  return [
    ...staleOnes.map((value, index) => ({
      value,
      label: labelOf(value),
      groupLabel: index === 0 ? staleLabel : undefined,
    })),
    ...others.map((value, index) => ({
      value,
      label: labelOf(value),
      groupLabel: index === 0 ? t('Other') : undefined,
    })),
  ];
}

interface ModelRuleFieldsProps {
  value: ModelRuleFormValue;
  onChange: (next: ModelRuleFormValue) => void;
  disabled: boolean;
  providerOptions: readonly PickerOption[];
  languageOptions: readonly PickerOption[];
  catalogModels: readonly HarnessCatalogModel[];
  preview: ModelRulePreview | null;
  names: NameLookup;
  titleError?: string;
  bodyError?: string;
}

function ModelRuleFields({
  value,
  onChange,
  disabled,
  providerOptions,
  languageOptions,
  catalogModels,
  preview,
  names,
  titleError,
  bodyError,
}: ModelRuleFieldsProps) {
  const baseId = useId();
  const titleId = `${baseId}-title`;
  const bodyId = `${baseId}-body`;
  const reachId = `${baseId}-reach`;
  const staleProviders = useMemo(() => new Set(preview?.staleProviders), [preview]);
  const staleModels = useMemo(() => new Set(preview?.staleModels), [preview]);

  const providerChoices = useMemo<PickerOption[]>(() => {
    const listed = new Set(providerOptions.map((option) => option.value));
    return [
      { value: ANY, label: t('All providers') },
      ...providerOptions,
      ...storedExtras(value.provider, listed, staleProviders, t('Model rule: Not configured'), names.provider),
    ];
  }, [names.provider, providerOptions, staleProviders, value.provider]);

  const modelChoices = useMemo<PickerOption[]>(() => {
    const providersOf = new Map<string, string[]>();
    for (const entry of catalogModels) {
      if (value.provider.length && !value.provider.includes(entry.provider)) continue;
      const providers = providersOf.get(entry.model) ?? [];
      const name = names.provider(entry.provider);
      if (!providers.includes(name)) providers.push(name);
      providersOf.set(entry.model, providers);
    }
    const families = new Map<string, string[]>();
    for (const model of providersOf.keys()) {
      const family = modelFamilyOf(model);
      families.set(family, [...(families.get(family) ?? []), model]);
    }
    const listed = new Set<string>();
    const familyOptions: PickerOption[] = [];
    for (const [family, models] of families) {
      listed.add(`${family}*`);
      familyOptions.push({ value: `${family}*`, label: t('All in family'), groupLabel: family });
      for (const model of models) {
        listed.add(model);
        familyOptions.push({ value: model, label: model, description: providersOf.get(model)?.join(', ') });
      }
    }
    const extras = storedExtras(value.model, listed, staleModels, t('Model rule: Not configured'), (model) => model);
    const staleFirst = extras.filter((option) => staleModels.has(option.value));
    return [
      { value: ANY, label: t('All models') },
      ...staleFirst,
      ...familyOptions,
      ...extras.filter((option) => !staleModels.has(option.value)),
    ];
  }, [catalogModels, names.provider, staleModels, value.model, value.provider]);

  const roleChoices = useMemo<PickerOption[]>(
    () => HARNESS_MODEL_RULE_ROLES.map((role) => ({ value: role, label: roleDisplayLabel(role) })),
    []
  );

  const languageChoices = useMemo<PickerOption[]>(() => {
    const listed = new Set(languageOptions.map((option) => option.value));
    return [
      { value: ANY, label: t('All languages') },
      ...languageOptions,
      ...storedExtras(value.language, listed, new Set(), '', names.language),
    ];
  }, [languageOptions, names.language, value.language]);

  const pick = (field: 'provider' | 'model' | 'language') => (next: string) =>
    onChange({ ...value, [field]: next === ANY ? [] : toggleIn(value[field], next) });

  const addPattern = (pattern: string) => {
    if (!value.model.includes(pattern)) onChange({ ...value, model: [...value.model, pattern] });
  };

  const hasStaleModel = value.model.some((model) => staleModels.has(model));
  const reachCount = preview?.count ?? 0;

  return (
    <>
      <div className="harness-field">
        <label htmlFor={titleId} className="harness-field-label">
          {t('Title')}
        </label>
        <input
          id={titleId}
          type="text"
          name="model-rule-label"
          className="harness-input"
          value={value.label}
          placeholder={t('e.g. Keep responses short')}
          maxLength={80}
          autoComplete="off"
          disabled={disabled}
          aria-invalid={Boolean(titleError)}
          onChange={(event) => onChange({ ...value, label: event.currentTarget.value })}
        />
        {titleError && (
          <p className="harness-field-error" role="alert">
            {titleError}
          </p>
        )}
      </div>
      <div className="harness-core-target">
        <div className="harness-core-target-grid">
          <div className="harness-field">
            <span className="harness-field-label">{t('Model rule: Provider')}</span>
            <OpenSelect
              className="settings-select"
              ariaLabel={t('Model rule: Provider')}
              multiple
              values={value.provider.length ? value.provider : [ANY]}
              displayValue={firstAndMore(value.provider.map(names.provider), t('All providers'))}
              disabled={disabled}
              options={providerChoices}
              onChange={pick('provider')}
            />
          </div>
          <div className="harness-field">
            <span className="harness-field-label">{t('Model')}</span>
            <OpenSelect
              className="settings-select"
              ariaLabel={t('Model')}
              multiple
              values={value.model.length ? value.model : [ANY]}
              displayValue={firstAndMore(value.model, t('All models'))}
              trailing={
                hasStaleModel ? (
                  <i className="harness-core-warn-dot" title={t('Model not configured')} aria-hidden="true" />
                ) : undefined
              }
              disabled={disabled}
              options={modelChoices}
              menuMinWidth={264}
              onChange={pick('model')}
              footer={<ModelPatternEntry onAdd={addPattern} />}
            />
          </div>
          <div className="harness-field">
            <span className="harness-field-label">{t('Role')}</span>
            <OpenSelect
              className="settings-select"
              ariaLabel={t('Role')}
              multiple
              values={value.role}
              displayValue={roleSummary(value.role)}
              disabled={disabled}
              options={roleChoices}
              onChange={(role) => {
                const picked = toggleIn(value.role, role);
                onChange({ ...value, role: HARNESS_MODEL_RULE_ROLES.filter((entry) => picked.includes(entry)) });
              }}
            />
          </div>
          <div className="harness-field">
            <span className="harness-field-label">{t('Model rule: Response language')}</span>
            <OpenSelect
              className="settings-select"
              ariaLabel={t('Model rule: Response language')}
              multiple
              values={value.language.length ? value.language : [ANY]}
              displayValue={firstAndMore(value.language.map(names.language), t('All languages'))}
              disabled={disabled}
              options={languageChoices}
              onChange={pick('language')}
            />
          </div>
        </div>
        {value.role.length === 0 && (
          <p className="harness-field-error" role="alert">
            {t('Select at least one role.')}
          </p>
        )}
      </div>
      <div className="harness-field">
        <label htmlFor={bodyId} className="harness-field-label">
          {t('Instruction content')}
        </label>
        <textarea
          id={bodyId}
          name="model-rule-body"
          className="harness-textarea"
          value={value.body}
          rows={4}
          placeholder={t('Enter instructions to apply to this model.')}
          spellCheck={false}
          disabled={disabled}
          onChange={(event) => onChange({ ...value, body: event.currentTarget.value })}
        />
        {bodyError && (
          <p className="harness-field-error" role="alert">
            {bodyError}
          </p>
        )}
      </div>
      <section className="harness-core-reach" aria-live="polite" aria-labelledby={reachId}>
        <div className="harness-core-reach-head">
          <span id={reachId} className="harness-field-label">
            {t('Model rule: Applies to')}
          </span>
          {reachCount > 0 && (
            <span className="harness-core-reach-count">{t('{{count}} routes', { count: reachCount })}</span>
          )}
        </div>
        {preview &&
          (preview.routes.length > 0 ? (
            <ul>
              {preview.routes.map((route) => (
                <li key={`${route.role}:${route.agentId}:${route.fallback}:${route.provider}/${route.model}`}>
                  {routeLabel(route, names)}
                  {route.fallback && <span className="harness-core-reach-note"> · {t('Model rule: Fallback')}</span>}
                  {' · '}
                  <code>{`${route.provider}/${route.model}`}</code>
                  {route.languageUnknown && (
                    <span className="harness-core-reach-note"> · {t('Model rule: Language unknown')}</span>
                  )}
                </li>
              ))}
            </ul>
          ) : (
            <p className="harness-core-reach-empty">
              <NoMatch />
            </p>
          ))}
      </section>
    </>
  );
}

interface ModelRuleRowProps {
  file: InstructionFile;
  disabled: boolean;
  busy: boolean;
  preview: ModelRulePreview | null | undefined;
  names: NameLookup;
  onOpen: () => void;
  onToggle: (enabled: boolean) => void;
}

function ModelRuleRow({ file, disabled, busy, preview, names, onOpen, onToggle }: ModelRuleRowProps) {
  const title = file.label || file.id;
  const value = formValueFromFile(file);
  return (
    <article className={`harness-block harness-core-model-row${disabled ? ' is-disabled' : ''}`}>
      <div className="harness-row">
        <button type="button" className="harness-row-trigger" aria-haspopup="dialog" onClick={onOpen}>
          <span className="harness-row-title">{title}</span>
          <InstructionBadges file={badgeFileFor(file.shipped ? file : { ...file, modified: false })} />
          <ChevronRight aria-hidden="true" size={14} className="harness-chevron" />
          <RuleTargetLine value={value} preview={preview} names={names} />
          <RuleScopeLine value={value} preview={preview} names={names} />
        </button>
        {disabled && (
          <span className="settings-status-text" aria-hidden="true">
            {t('Inactive')}
          </span>
        )}
        <CompactSwitch label={title} checked={!disabled} disabled={busy} optimistic={false} onChange={onToggle} />
      </div>
    </article>
  );
}

export function HarnessModelPanel(context: PanelContext) {
  const controller = useHarnessController(context);
  const { models: catalogModels } = useHarnessModelCatalog(context, true);
  const [addOpen, setAddOpen] = useState(false);
  const [creating, setCreating] = useState(false);
  const [addForm, setAddForm] = useState<ModelRuleFormValue>(newRuleForm);
  const [submitAttempted, setSubmitAttempted] = useState(false);
  const [editing, setEditing] = useState<ModelRuleEditState | null>(null);
  const [saving, setSaving] = useState(false);
  const [confirmKind, setConfirmKind] = useState<'reset' | 'delete' | null>(null);
  const { previewModelRuleMatches } = controller;

  const rawModelFiles = controller.filesFor('model');
  const orderedFiles = useMemo(
    () => applyBlockOrder(rawModelFiles, controller.meta.order.model, (file) => file.id),
    [controller.meta.order.model, rawModelFiles]
  );
  const shippedFiles = useMemo(() => orderedFiles.filter((file) => file.shipped === true), [orderedFiles]);
  const customFiles = useMemo(() => orderedFiles.filter((file) => !file.shipped), [orderedFiles]);
  const existingIds = useMemo(() => new Set(orderedFiles.map((file) => file.id)), [orderedFiles]);

  const providerOptions = useMemo<PickerOption[]>(() => {
    const map = new Map<string, string>();
    const setup = record(context.data.providerSetup);
    for (const bucket of [setup.api, setup.oauth, setup.local]) {
      for (const entry of rows(bucket)) {
        const id = String(entry.id || entry.provider || '').trim();
        if (!id || map.has(id)) continue;
        const name = String(entry.name || entry.label || '').trim() || providerDisplayName(id);
        map.set(id, name);
      }
    }
    for (const entry of catalogModels) {
      if (map.has(entry.provider)) continue;
      map.set(entry.provider, entry.providerName || providerDisplayName(entry.provider));
    }
    return [...map.entries()]
      .map(([value, display]) => ({ value, label: display }))
      .sort((left, right) => left.label.localeCompare(right.label));
  }, [catalogModels, context.data.providerSetup]);

  const profileLanguages = record(context.data.profile).languages;
  const languageOptions = useMemo<PickerOption[]>(
    () =>
      rows(profileLanguages)
        .map((entry) => ({ value: String(entry.id || entry.value || ''), label: entryLabel(entry) }))
        .filter((option) => option.value && option.value !== 'system'),
    [profileLanguages]
  );

  const visible = context.active !== false;
  const { values: references } = useSidebarReferences(context.api, AGENT_REFERENCE_KEYS, visible, false);
  const agentRoster = useMemo(() => agentRosterOf(references.agents), [references.agents]);
  const names = useMemo<NameLookup>(
    () => ({
      provider: (id) => providerOptions.find((option) => option.value === id)?.label ?? providerDisplayName(id),
      language: (id) => languageOptions.find((option) => option.value === id)?.label ?? id,
      agent: (id) => agentRoster.find((agent) => agent.id === id)?.label ?? '',
    }),
    [agentRoster, languageOptions, providerOptions]
  );

  const rowKeys = useMemo(
    () => [...new Set(orderedFiles.map((file) => targetKey(formValueFromFile(file))))],
    [orderedFiles]
  );
  // Routes, agents and roles change in other settings pages: re-read the reach then, and on each return to this page.
  const [previewEpoch, setPreviewEpoch] = useState(0);
  const wasVisible = useRef(visible);
  useEffect(() => {
    if (visible && !wasVisible.current) setPreviewEpoch((epoch) => epoch + 1);
    wasVisible.current = visible;
    if (!visible) return undefined;
    return subscribeSetupChanges(() => setPreviewEpoch((epoch) => epoch + 1));
  }, [visible]);
  const previewGeneration = useMemo(() => ({ providerOptions, previewEpoch }), [providerOptions, previewEpoch]);
  const rowPreviews = useRulePreviews(previewModelRuleMatches, rowKeys, previewGeneration);

  const dialogForm = editing ? editing.draft : addOpen ? addForm : null;
  const dialogPreview = useDebouncedRulePreview(previewModelRuleMatches, dialogForm ? targetKey(dialogForm) : null);

  const editingFile = editing ? orderedFiles.find((file) => file.id === editing.id) : undefined;
  const editingId = editing?.id;
  useEffect(() => {
    if (!editingId) return;
    if (!editingFile) {
      setEditing(null);
      return;
    }
    setEditing((current) => {
      if (!current) return current;
      const incoming = formValueFromFile(editingFile);
      if (editingFile.revision === current.baseRevision && !isFormDirty(incoming, current.base)) return current;
      const adoptConflict = current.conflictFrom !== null && editingFile.revision !== current.conflictFrom;
      return !isFormDirty(current.draft, current.base) || adoptConflict ? editStateFromFile(editingFile) : current;
    });
  }, [editingFile, editingId]);

  const canReset =
    shippedFiles.some((file) => file.userOverride || controller.isBlockDisabled('model', file.id)) ||
    Boolean(controller.meta.order.model?.length);

  const openAddModal = () => {
    setAddForm(newRuleForm());
    setSubmitAttempted(false);
    setAddOpen(true);
  };

  const closeAddModal = () => {
    if (creating) return;
    setAddOpen(false);
  };

  const closeEdit = useCallback(() => {
    if (saving) return;
    setConfirmKind(null);
    setEditing(null);
  }, [saving]);

  const titleMissing = !addForm.label.trim();
  const bodyMissing = !addForm.body.trim();
  const rolesMissing = addForm.role.length === 0;

  const handleCreate = async () => {
    setSubmitAttempted(true);
    if (titleMissing || bodyMissing || rolesMissing || creating) return;
    setCreating(true);
    try {
      const outcome = await controller.saveModelRule(
        draftFromForm(uniqueRuleId(addForm.label, existingIds), addForm, '')
      );
      if (outcome.ok) setAddOpen(false);
    } finally {
      setCreating(false);
    }
  };

  const settleEdit = async (run: () => Promise<HarnessMutationOutcome<unknown>>) => {
    setSaving(true);
    try {
      const outcome = await run();
      if (outcome.ok) {
        setConfirmKind(null);
        setEditing(null);
      } else if (outcome.conflict && editingFile) {
        const latest = editingFile;
        setEditing((current) => {
          if (!current) return current;
          const incoming = formValueFromFile(latest);
          return latest.revision !== current.baseRevision || isFormDirty(incoming, current.base)
            ? editStateFromFile(latest)
            : { ...current, conflictFrom: current.baseRevision };
        });
      }
    } finally {
      setSaving(false);
    }
  };

  const editDirty = editing ? isFormDirty(editing.draft, editing.base) : false;
  const editTitleMissing = editing ? !editing.draft.label.trim() : false;
  const editBodyMissing = editing ? !editing.draft.body.trim() : false;
  const editValid = Boolean(editing) && !editTitleMissing && !editBodyMissing && (editing?.draft.role.length ?? 0) > 0;
  const editTitle = editingFile ? editingFile.label || editingFile.id : '';

  const renderRow = (file: InstructionFile) => (
    <ModelRuleRow
      key={file.id}
      file={file}
      disabled={controller.isBlockDisabled('model', file.id)}
      busy={controller.busy}
      preview={rowPreviews.get(targetKey(formValueFromFile(file)))}
      names={names}
      onOpen={() => {
        setConfirmKind(null);
        setEditing(editStateFromFile(file));
      }}
      onToggle={(enabled) => void controller.toggleBlock('model', file.id, enabled)}
    />
  );

  const note = <span className="harness-core-model-note">{t('Applies from the next request')}</span>;

  return (
    <HarnessPageShell
      category="model"
      canReset={canReset}
      busy={controller.busy}
      onReset={async () => {
        await controller.resetCategory('model');
      }}
      error={controller.error}
      onRetry={() => void controller.reload()}
    >
      {shippedFiles.length > 0 && <Group title={t('Model rules')}>{shippedFiles.map(renderRow)}</Group>}
      <Group
        title={t('Individual instructions')}
        actions={
          <HarnessAddButton ariaLabel={t('Add model instruction')} disabled={controller.busy} onClick={openAddModal} />
        }
      >
        {customFiles.length === 0 ? <ListEmpty text={t('No instructions added yet.')} /> : customFiles.map(renderRow)}
      </Group>
      <HarnessModalDialog
        open={addOpen}
        title={t('Add model instruction')}
        className="harness-core-model-dialog"
        onClose={closeAddModal}
        onSubmit={() => void handleCreate()}
        footer={
          <>
            {note}
            <ActionButton disabled={creating} onClick={closeAddModal}>
              {t('Cancel')}
            </ActionButton>
            <button type="submit" className="settings-action primary" disabled={creating || rolesMissing}>
              {t('Add')}
            </button>
          </>
        }
      >
        <ModelRuleFields
          value={addForm}
          onChange={setAddForm}
          disabled={creating}
          providerOptions={providerOptions}
          languageOptions={languageOptions}
          catalogModels={catalogModels}
          preview={addOpen ? dialogPreview : null}
          names={names}
          titleError={submitAttempted && titleMissing ? t('Enter a title.') : undefined}
          bodyError={submitAttempted && !titleMissing && bodyMissing ? t('Enter instructions.') : undefined}
        />
      </HarnessModalDialog>
      {editing && editingFile && (
        <HarnessModalDialog
          title={t('Edit model instruction')}
          className="harness-core-model-dialog"
          onClose={closeEdit}
          onSubmit={() => {
            if (!editDirty || !editValid || saving) return;
            void settleEdit(() =>
              controller.saveModelRule(draftFromForm(editing.id, editing.draft, editing.baseRevision))
            );
          }}
          footer={
            <>
              {note}
              {editing.shipped && editingFile.userOverride && (
                <ActionButton disabled={saving} onClick={() => setConfirmKind('reset')}>
                  {t('Reset to default')}
                </ActionButton>
              )}
              {!editing.shipped && (
                <ActionButton danger disabled={saving} onClick={() => setConfirmKind('delete')}>
                  {t('Delete')}
                </ActionButton>
              )}
              <ActionButton disabled={saving} onClick={closeEdit}>
                {t('Cancel')}
              </ActionButton>
              <button type="submit" className="settings-action primary" disabled={!editDirty || !editValid || saving}>
                {t('Save')}
              </button>
            </>
          }
        >
          <ModelRuleFields
            value={editing.draft}
            onChange={(next) =>
              setEditing((current) => (current ? { ...current, draft: next, conflictFrom: null } : current))
            }
            disabled={saving}
            providerOptions={providerOptions}
            languageOptions={languageOptions}
            catalogModels={catalogModels}
            preview={dialogPreview}
            names={names}
            titleError={editDirty && editTitleMissing ? t('Enter a title to save.') : undefined}
            bodyError={editDirty && editBodyMissing ? t('Enter instructions to save.') : undefined}
          />
        </HarnessModalDialog>
      )}
      {editing && confirmKind === 'reset' && (
        <SettingsConfirmDialog
          portal
          options={{
            title: t('Reset to default?'),
            description: t('{{item}} instructions return to the built-in text. Your edits are removed.', {
              item: editTitle,
            }),
            confirmLabel: t('Reset'),
            danger: true,
            onConfirm: () => settleEdit(() => controller.resetInstruction('model', editing.id, editing.baseRevision)),
          }}
          onClose={() => setConfirmKind(null)}
        />
      )}
      {editing && confirmKind === 'delete' && (
        <SettingsConfirmDialog
          portal
          options={{
            title: t('Delete custom instruction?'),
            description: t('{{item}} will be permanently removed.', { item: editTitle }),
            confirmLabel: t('Delete'),
            danger: true,
            onConfirm: () => settleEdit(() => controller.deleteModelRule(editing.id, editing.baseRevision)),
          }}
          onClose={() => setConfirmKind(null)}
        />
      )}
    </HarnessPageShell>
  );
}

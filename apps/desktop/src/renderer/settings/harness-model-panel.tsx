import { useEffect, useId, useMemo, useRef, useState } from 'react';

import { OpenSelect } from '../OpenSelect';
import { t } from '../i18n';
import { providerDisplayName } from '../provider-display';
import { record } from '../record-utils';
import { ActionButton, Group, ListEmpty } from './capability-controls';
import { type PanelContext, rows } from './capability-data';
import {
  HarnessAccordionRow,
  HarnessAddButton,
  HarnessMarkdownEditor,
  HarnessModalDialog,
  HarnessPageShell,
} from './harness-shared';
import { type HarnessMutationOutcome, useHarnessController } from './harness-state';
import { badgeFileFor, type HarnessCatalogModel, useHarnessModelCatalog } from './harness-system-panel';
import {
  applyBlockOrder,
  HARNESS_MODEL_RULE_ROLES,
  type InstructionFile,
  type ModelRuleDraft,
  toHarnessSlug,
} from './harness-types';
import { InstructionBadges } from './instruction-editor';
import './harness-panels-core.css';

const MAX_VISIBLE_BADGE_VALUES = 2;
const FALLBACK_RULE_ID = 'model-rule';

interface PickerOption {
  value: string;
  label: string;
}

interface ModelRuleFormValue {
  label: string;
  provider: string[];
  model: string[];
  /** Carried as stored: the form does not edit it. */
  language: string[];
  role: string[];
  body: string;
}

interface ModelRuleEditorState {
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

function sameStringList(left: readonly string[], right: readonly string[]): boolean {
  return left.length === right.length && left.every((value, index) => value === right[index]);
}

function roleDisplayLabel(role: string): string {
  switch (role) {
    case 'lead':
      return t('Lead');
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

function syncedModelState(file: InstructionFile): ModelRuleEditorState {
  const value = formValueFromFile(file);
  return { draft: value, base: value, baseRevision: file.revision, conflictFrom: null };
}

function isFormDirty(draft: ModelRuleFormValue, base: ModelRuleFormValue): boolean {
  return (
    draft.label.trim() !== base.label.trim() ||
    !sameStringList(draft.provider, base.provider) ||
    !sameStringList(draft.model, base.model) ||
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

function uniqueRuleId(label: string, existingIds: ReadonlySet<string>): string {
  const base = toHarnessSlug(label) || FALLBACK_RULE_ID;
  if (!existingIds.has(base)) return base;
  let suffix = 2;
  while (existingIds.has(`${base}-${suffix}`)) suffix += 1;
  return `${base}-${suffix}`;
}

function modelsOf(catalogModels: readonly HarnessCatalogModel[], provider: string): PickerOption[] {
  return catalogModels
    .filter((entry) => entry.provider === provider)
    .map((entry) => ({ value: entry.model, label: entry.display }));
}

function newRuleForm(
  providerOptions: readonly PickerOption[],
  catalogModels: readonly HarnessCatalogModel[]
): ModelRuleFormValue {
  const provider = providerOptions[0]?.value ?? '';
  const model = provider ? modelsOf(catalogModels, provider)[0]?.value : undefined;
  return {
    label: '',
    provider: provider ? [provider] : [],
    model: model ? [model] : [],
    language: [],
    role: [...HARNESS_MODEL_RULE_ROLES],
    body: '',
  };
}

function formatScopeBadge(values: readonly string[], format: (value: string) => string): string {
  const formatted = values.map(format);
  if (formatted.length <= MAX_VISIBLE_BADGE_VALUES) return formatted.join(', ');
  return `${formatted.slice(0, MAX_VISIBLE_BADGE_VALUES).join(', ')} +${formatted.length - MAX_VISIBLE_BADGE_VALUES}`;
}

function ModelScopeBadges({
  file,
  catalogModels,
}: {
  file: InstructionFile;
  catalogModels: readonly HarnessCatalogModel[];
}) {
  const modelName = (id: string) => catalogModels.find((entry) => entry.model === id)?.display ?? id;
  const roles = normalizeModelRuleRoles(file.role);
  const badges: Array<{ key: string; text: string; title: string }> = [];
  if (file.provider?.length) {
    badges.push({
      key: 'provider',
      text: formatScopeBadge(file.provider, providerDisplayName),
      title: file.provider.map(providerDisplayName).join(', '),
    });
  }
  if (file.model?.length) {
    badges.push({
      key: 'model',
      text: formatScopeBadge(file.model, modelName),
      title: file.model.map(modelName).join(', '),
    });
  }
  if (roles.length < HARNESS_MODEL_RULE_ROLES.length) {
    badges.push({
      key: 'role',
      text: formatScopeBadge(roles, roleDisplayLabel),
      title: roles.map(roleDisplayLabel).join(', '),
    });
  }
  return (
    <>
      {badges.map((badge) => (
        <span key={badge.key} className="harness-badge-muted" title={badge.title}>
          {badge.text}
        </span>
      ))}
    </>
  );
}

interface ModelRuleTargetFieldsProps {
  value: ModelRuleFormValue;
  onChange: (next: ModelRuleFormValue) => void;
  disabled?: boolean;
  providerOptions: readonly PickerOption[];
  catalogModels: readonly HarnessCatalogModel[];
  titleError?: string;
}

function ModelRuleTargetFields({
  value,
  onChange,
  disabled = false,
  providerOptions,
  catalogModels,
  titleError,
}: ModelRuleTargetFieldsProps) {
  const baseId = useId();
  const titleId = `${baseId}-title`;
  const roleLabelId = `${baseId}-role-label`;
  const provider = value.provider[0] ?? '';
  const model = value.model[0] ?? '';

  const providerChoices = useMemo<PickerOption[]>(() => {
    const options = [{ value: '', label: t('Any provider') }, ...providerOptions];
    if (provider && !providerOptions.some((option) => option.value === provider)) {
      options.push({ value: provider, label: providerDisplayName(provider) });
    }
    return options;
  }, [provider, providerOptions]);

  const modelChoices = useMemo<PickerOption[]>(() => {
    const options = [{ value: '', label: t('Any model') }, ...(provider ? modelsOf(catalogModels, provider) : [])];
    for (const stored of value.model) {
      if (!options.some((option) => option.value === stored)) options.push({ value: stored, label: stored });
    }
    return options;
  }, [catalogModels, provider, value.model]);

  const toggleRole = (role: string) => {
    const picked = new Set(value.role);
    if (picked.has(role)) picked.delete(role);
    else picked.add(role);
    onChange({ ...value, role: HARNESS_MODEL_RULE_ROLES.filter((entry) => picked.has(entry)) });
  };

  return (
    <div className="harness-core-field-grid">
      <div className="harness-field harness-core-field-span">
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
      <div className="harness-field">
        <span className="harness-field-label">{t('Provider')}</span>
        <OpenSelect
          className="settings-select"
          ariaLabel={t('Provider')}
          value={provider}
          disabled={disabled}
          options={providerChoices}
          onChange={(next) => {
            const first = next ? modelsOf(catalogModels, next)[0]?.value : undefined;
            onChange({ ...value, provider: next ? [next] : [], model: first ? [first] : [] });
          }}
        />
      </div>
      <div className="harness-field">
        <span className="harness-field-label">{t('Model')}</span>
        <OpenSelect
          className="settings-select"
          ariaLabel={t('Model')}
          value={model}
          disabled={disabled || !provider}
          options={modelChoices}
          onChange={(next) => onChange({ ...value, model: next ? [next] : [] })}
        />
      </div>
      <div className="harness-field harness-core-field-span">
        <span id={roleLabelId} className="harness-field-label">
          {t('Role')}
        </span>
        {/* biome-ignore lint/a11y/useSemanticElements: compact checkbox row inside the grid; fieldset default chrome breaks field spacing. */}
        <div className="harness-core-roles" role="group" aria-labelledby={roleLabelId}>
          {HARNESS_MODEL_RULE_ROLES.map((role) => (
            <label key={role} className="harness-core-role-option">
              <input
                type="checkbox"
                name={`model-rule-role-${role}`}
                checked={value.role.includes(role)}
                disabled={disabled}
                onChange={() => toggleRole(role)}
              />
              <span>{roleDisplayLabel(role)}</span>
            </label>
          ))}
        </div>
        {value.role.length === 0 && (
          <p className="harness-field-error" role="alert">
            {t('Select at least one role.')}
          </p>
        )}
      </div>
    </div>
  );
}

interface ModelRuleRowProps {
  file: InstructionFile;
  shipped: boolean;
  disabled: boolean;
  busy: boolean;
  resetEpoch: number;
  providerOptions: readonly PickerOption[];
  catalogModels: readonly HarnessCatalogModel[];
  onToggle: (enabled: boolean) => void;
  onSave: (draft: ModelRuleDraft) => Promise<HarnessMutationOutcome<InstructionFile>>;
  onReset?: (expectedRevision: string) => Promise<HarnessMutationOutcome<InstructionFile>>;
  onDelete?: (expectedRevision: string) => Promise<HarnessMutationOutcome<void>>;
}

function ModelRuleRow({
  file,
  shipped,
  disabled,
  busy,
  resetEpoch,
  providerOptions,
  catalogModels,
  onToggle,
  onSave,
  onReset,
  onDelete,
}: ModelRuleRowProps) {
  const [expanded, setExpanded] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [state, setState] = useState<ModelRuleEditorState>(() => syncedModelState(file));
  const latestFileRef = useRef(file);
  latestFileRef.current = file;
  const lastResetEpochRef = useRef(resetEpoch);

  useEffect(() => {
    setState((current) => {
      const incoming = formValueFromFile(file);
      const unchangedBase = current.baseRevision === file.revision && !isFormDirty(incoming, current.base);
      if (unchangedBase && (expanded || !isFormDirty(current.draft, current.base))) return current;
      const dirty = isFormDirty(current.draft, current.base);
      const adoptConflict =
        current.conflictFrom !== null && (file.revision !== current.conflictFrom || isFormDirty(incoming, current.base));
      if (!expanded || !dirty || adoptConflict) return syncedModelState(file);
      return current;
    });
  }, [expanded, file]);

  useEffect(() => {
    if (lastResetEpochRef.current === resetEpoch) return;
    lastResetEpochRef.current = resetEpoch;
    setState(syncedModelState(latestFileRef.current));
    setExpanded(false);
  }, [resetEpoch]);

  const rowTitle = file.label || file.id;
  const rowBusy = busy || submitting;
  const dirty = isFormDirty(state.draft, state.base);
  const titleMissing = !state.draft.label.trim();
  const bodyMissing = !state.draft.body.trim();
  const valid = !titleMissing && !bodyMissing && state.draft.role.length > 0;

  const reconcileConflict = () => {
    const latest = latestFileRef.current;
    const incoming = formValueFromFile(latest);
    setState((current) =>
      latest.revision !== current.baseRevision || isFormDirty(incoming, current.base)
        ? syncedModelState(latest)
        : { ...current, conflictFrom: current.baseRevision }
    );
  };

  const settle = async (run: () => Promise<HarnessMutationOutcome<InstructionFile | void>>) => {
    setSubmitting(true);
    try {
      const outcome = await run();
      if (outcome.ok && outcome.value) setState(syncedModelState(outcome.value));
      else if (!outcome.ok && outcome.conflict) reconcileConflict();
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <HarnessAccordionRow
      title={rowTitle}
      className="harness-core-model-row"
      badges={
        <>
          <InstructionBadges file={badgeFileFor(file)} />
          <ModelScopeBadges file={file} catalogModels={catalogModels} />
        </>
      }
      disabled={disabled}
      expanded={expanded}
      onExpandedChange={(next) => {
        if (next) setState(syncedModelState(file));
        setExpanded(next);
      }}
      toggle={{ checked: !disabled, disabled: busy, optimistic: false, onChange: onToggle }}
    >
      <HarnessMarkdownEditor
        header={
          <ModelRuleTargetFields
            value={state.draft}
            onChange={(next) => setState((current) => ({ ...current, draft: next, conflictFrom: null }))}
            disabled={rowBusy}
            providerOptions={providerOptions}
            catalogModels={catalogModels}
            titleError={dirty && titleMissing ? t('Enter a title to save.') : undefined}
          />
        }
        bodyLabel={t('Instruction content')}
        placeholder={t('Enter instructions to apply to this model.')}
        value={state.draft.body}
        onChange={(next) =>
          setState((current) => ({ ...current, draft: { ...current.draft, body: next }, conflictFrom: null }))
        }
        footer={
          dirty && bodyMissing ? (
            <p className="harness-field-error" role="alert">
              {t('Enter instructions to save.')}
            </p>
          ) : undefined
        }
        ariaLabel={t('{{item}} instructions', { item: rowTitle })}
        dirty={dirty}
        valid={valid}
        busy={rowBusy}
        onSave={() => settle(() => onSave(draftFromForm(file.id, state.draft, state.baseRevision)))}
        onCancel={() => {
          setState(syncedModelState(file));
          setExpanded(false);
        }}
        onReset={
          onReset && shipped && file.userOverride ? () => settle(() => onReset(state.baseRevision)) : undefined
        }
        resetDescription={t('{{item}} instructions return to the built-in text. Your edits are removed.', {
          item: rowTitle,
        })}
        onDelete={onDelete && !shipped ? () => settle(() => onDelete(state.baseRevision)) : undefined}
        deleteTitle={t('Delete custom instruction?')}
        deleteDescription={t('{{item}} will be permanently removed.', { item: rowTitle })}
      />
    </HarnessAccordionRow>
  );
}

export function HarnessModelPanel(context: PanelContext) {
  const controller = useHarnessController(context);
  const { models: catalogModels } = useHarnessModelCatalog(context, true);
  const [resetEpoch, setResetEpoch] = useState(0);
  const [addOpen, setAddOpen] = useState(false);
  const [creating, setCreating] = useState(false);
  const [addForm, setAddForm] = useState<ModelRuleFormValue | null>(null);
  const [submitAttempted, setSubmitAttempted] = useState(false);
  const modalBodyId = useId();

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

  const canReset =
    shippedFiles.some((file) => file.userOverride || controller.isBlockDisabled('model', file.id)) ||
    Boolean(controller.meta.order.model?.length);

  const handleResetCategory = async () => {
    const result = await controller.resetCategory('model');
    if (result) setResetEpoch((value) => value + 1);
  };

  const openAddModal = () => {
    setAddForm(newRuleForm(providerOptions, catalogModels));
    setSubmitAttempted(false);
    setAddOpen(true);
  };

  const closeAddModal = () => {
    if (creating) return;
    setAddOpen(false);
    setAddForm(null);
  };

  const form = addForm ?? newRuleForm(providerOptions, catalogModels);
  const titleMissing = !form.label.trim();
  const bodyMissing = !form.body.trim();
  const rolesMissing = form.role.length === 0;

  const handleCreate = async () => {
    setSubmitAttempted(true);
    if (titleMissing || bodyMissing || rolesMissing || creating) return;
    setCreating(true);
    try {
      const outcome = await controller.saveModelRule(draftFromForm(uniqueRuleId(form.label, existingIds), form, ''));
      if (outcome.ok) {
        setAddOpen(false);
        setAddForm(null);
      }
    } finally {
      setCreating(false);
    }
  };

  const renderRow = (file: InstructionFile, shipped: boolean) => (
    <ModelRuleRow
      key={file.id}
      file={file}
      shipped={shipped}
      disabled={controller.isBlockDisabled('model', file.id)}
      busy={controller.busy}
      resetEpoch={resetEpoch}
      providerOptions={providerOptions}
      catalogModels={catalogModels}
      onToggle={(enabled) => void controller.toggleBlock('model', file.id, enabled)}
      onSave={(draft) => controller.saveModelRule(draft)}
      onReset={shipped ? (expectedRevision) => controller.resetInstruction('model', file.id, expectedRevision) : undefined}
      onDelete={shipped ? undefined : (expectedRevision) => controller.deleteModelRule(file.id, expectedRevision)}
    />
  );

  return (
    <HarnessPageShell
      category="model"
      canReset={canReset}
      busy={controller.busy}
      onReset={handleResetCategory}
      error={controller.error}
      onRetry={() => void controller.reload()}
    >
      {shippedFiles.length > 0 && (
        <Group title={t('Model rules')}>{shippedFiles.map((file) => renderRow(file, true))}</Group>
      )}
      <Group
        title={t('Individual instructions')}
        actions={
          <HarnessAddButton ariaLabel={t('Add model instruction')} disabled={controller.busy} onClick={openAddModal} />
        }
      >
        {customFiles.length === 0 ? (
          <ListEmpty text={t('No instructions added yet.')} />
        ) : (
          customFiles.map((file) => renderRow(file, false))
        )}
      </Group>
      <HarnessModalDialog
        open={addOpen}
        title={t('Add model instruction')}
        onClose={closeAddModal}
        onSubmit={() => void handleCreate()}
        footer={
          <>
            <ActionButton disabled={creating} onClick={closeAddModal}>
              {t('Cancel')}
            </ActionButton>
            <button type="submit" className="settings-action primary" disabled={creating || rolesMissing}>
              {t('Add')}
            </button>
          </>
        }
      >
        <ModelRuleTargetFields
          value={form}
          onChange={setAddForm}
          disabled={creating}
          providerOptions={providerOptions}
          catalogModels={catalogModels}
          titleError={submitAttempted && titleMissing ? t('Enter a title.') : undefined}
        />
        <div className="harness-field">
          <label htmlFor={modalBodyId} className="harness-field-label">
            {t('Instruction content')}
          </label>
          <textarea
            id={modalBodyId}
            name="model-rule-body"
            className="harness-textarea"
            value={form.body}
            rows={5}
            placeholder={t('Enter instructions to apply to this model.')}
            spellCheck={false}
            disabled={creating}
            onChange={(event) => {
              const nextBody = event.currentTarget.value;
              setAddForm((current) => ({ ...(current ?? form), body: nextBody }));
            }}
          />
          {submitAttempted && !titleMissing && bodyMissing && (
            <p className="harness-field-error" role="alert">
              {t('Enter instructions.')}
            </p>
          )}
        </div>
      </HarnessModalDialog>
    </HarnessPageShell>
  );
}

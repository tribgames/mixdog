import { ArrowRight, GripVertical } from 'lucide-react';
import {
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from 'react';

import { ErrorNotice } from '../ErrorNotice';
import { t } from '../i18n';
import {
  heldModelManagementCatalog,
  readModelManagementCatalog,
  subscribeModelManagementCatalog,
} from '../model-catalog-cache';
import { record } from '../record-utils';
import { ActionButton, Group, ListEmpty, SelectRow } from './capability-controls';
import { label, type PanelContext, rows, sectionError } from './capability-data';
import {
  HarnessAccordionRow,
  type HarnessAccordionRowProps,
  HarnessAddButton,
  HarnessMarkdownEditor,
  HarnessModalDialog,
  HarnessPageShell,
  type HarnessRowRadio,
  type HarnessRowToggle,
} from './harness-shared';
import { type HarnessMutationOutcome, useHarnessController } from './harness-state';
import { HarnessSystemPreview } from './harness-system-preview';
import {
  applyBlockOrder,
  HARNESS_TOOL_CLASSES,
  type HarnessMeta,
  type InstructionFile,
  isToolDisabledForClass,
} from './harness-types';
import { InstructionBadges } from './instruction-editor';
import { usePointerReorder } from '../pointer-reorder';
import './harness-panels-core.css';
import './harness-system-panel.css';

export interface HarnessCatalogModel {
  provider: string;
  model: string;
  display: string;
  providerName?: string;
}

const EMPTY_SUBSCRIBE = () => () => {};
const EMPTY_HELD = () => undefined;

function normalizeCatalogModels(raw: unknown): HarnessCatalogModel[] {
  if (!Array.isArray(raw)) return [];
  const seen = new Set<string>();
  const out: HarnessCatalogModel[] = [];
  for (const entry of raw) {
    const item = record(entry);
    const provider = String(item.provider || '').trim();
    const model = String(item.model || item.id || '').trim();
    if (!provider || !model) continue;
    const key = `${provider}:${model}`;
    if (seen.has(key)) continue;
    seen.add(key);
    const display = String(item.display || model).trim() || model;
    const providerName =
      typeof item.providerName === 'string' && item.providerName.trim() ? item.providerName.trim() : undefined;
    out.push({ provider, model, display, ...(providerName ? { providerName } : {}) });
  }
  return out;
}

export function useHarnessModelCatalog(
  { api, data, active }: Pick<PanelContext, 'api' | 'data' | 'active'>,
  loadOnMount = false
): {
  models: HarnessCatalogModel[];
} {
  const hasApi = Boolean(api);
  const subscribe = useCallback(
    (listener: () => void) => (hasApi ? subscribeModelManagementCatalog(api, listener) : () => {}),
    [api, hasApi]
  );
  const getHeld = useCallback(() => (hasApi ? heldModelManagementCatalog(api) : undefined), [api, hasApi]);
  const held = useSyncExternalStore(hasApi ? subscribe : EMPTY_SUBSCRIBE, getHeld, EMPTY_HELD);
  const hasDataModels = Array.isArray(data.models);

  const loadCatalog = useCallback(() => {
    if (!hasApi || held !== undefined || hasDataModels || (!api.invokeCapability && !api.listProviderModels)) return;
    void readModelManagementCatalog(api, false).catch(() => undefined);
  }, [api, hasApi, hasDataModels, held]);

  useEffect(() => {
    if (!loadOnMount || active === false) return;
    loadCatalog();
  }, [active, loadCatalog, loadOnMount]);

  const rawModels = held ?? (hasDataModels ? data.models : undefined);
  const models = useMemo(() => normalizeCatalogModels(rawModels), [rawModels]);
  return { models };
}

// `InstructionBadges` only reads `modified` and `problem`, but narrows `group` to legacy groups.
export function badgeFileFor(file?: InstructionFile) {
  return file ? { ...file, group: 'delegation' as const } : undefined;
}

function ruleCondition(file: InstructionFile): string | undefined {
  return [...(file.tools ?? []), ...(file.audience ?? [])].join(', ') || undefined;
}

type RuleLockReason = 'feature-off' | 'tool-off';

function ruleLockReason(
  file: InstructionFile,
  meta: HarnessMeta,
  featureBlockedTools: ReadonlySet<string>
): RuleLockReason | undefined {
  if (!file.tools?.length) return undefined;
  const names = file.tools.map((name) => name.trim().toLowerCase()).filter(Boolean);
  if (names.length === 0) return undefined;
  let allFeatureBlocked = true;
  for (const name of names) {
    const featureBlocked = featureBlockedTools.has(name);
    if (!featureBlocked && !HARNESS_TOOL_CLASSES.every((toolClass) => isToolDisabledForClass(meta, toolClass, name)))
      return undefined;
    if (!featureBlocked) allFeatureBlocked = false;
  }
  return allFeatureBlocked ? 'feature-off' : 'tool-off';
}

const SHARED_RULE_TITLES: Record<string, () => string> = {
  '05-tool-calls': () => t('Tool calls'),
  '10-tool-workflow': () => t('Tool workflow'),
  '15-exploration': () => t('Exploration'),
  '20-implementation': () => t('Implementation'),
  '25-editing': () => t('File editing'),
  '30-destructive': () => t('Destructive actions'),
  '35-execution': () => t('Execution'),
  '40-verification': () => t('Verification'),
  '45-delivery': () => t('Delivery'),
  '50-skills': () => t('Skills'),
  '52-plan': () => t('Plan'),
  '54-research': () => t('Research'),
  '56-explore-calls': () => t('Explore calls'),
  '58-explore-scope': () => t('Explore scope'),
  '60-agents': () => t('Agent management'),
  '62-edit-authoring': () => t('Edit authoring'),
  '64-patch-authoring': () => t('Patch authoring'),
  '66-worktrees': () => t('Worktrees'),
  '68-showing-visuals': () => t('Showing visuals'),
  '70-recall': () => t('Recall'),
  '72-memory': () => t('Memory'),
  '90-bot-mode': () => t('Bot mode'),
};

export function sharedRuleTitle(file: InstructionFile): string {
  return SHARED_RULE_TITLES[file.id]?.() ?? (file.label || file.id);
}

export function moveOrderId(ids: readonly string[], from: number, to: number): string[] {
  if (from === to || from < 0 || to < 0 || from >= ids.length || to >= ids.length) return [...ids];
  const next = [...ids];
  const [moved] = next.splice(from, 1);
  next.splice(to, 0, moved);
  return next;
}

export type HarnessRowDragProps = Required<Pick<HarnessAccordionRowProps, 'leading' | 'articleRef'>> &
  Pick<HarnessAccordionRowProps, 'lifted' | 'style'>;

/** Pointer drag on a grip (works for touch too) plus Alt+Up/Down on the focused grip; a drop commits the new order,
 *  and a pointer off the list's sides refuses it. The order saves optimistically, so the grips stay live while it
 *  saves and Alt+Arrow runs on from the grip it moved; `disabled` (a category reset in flight) stops them. */
export function useHarnessRowReorder(
  ids: readonly string[],
  onCommit: (next: string[]) => void,
  disabled = false
): (id: string, title: string) => HarnessRowDragProps {
  const gripsRef = useRef(new Map<string, HTMLButtonElement>());
  const refocusRef = useRef<string | null>(null);
  const refusedRef = useRef(false);
  const [refused, setRefused] = useState(false);

  useEffect(() => {
    const id = refocusRef.current;
    if (!id || !ids.includes(id)) return;
    refocusRef.current = null;
    gripsRef.current.get(id)?.focus();
  }, [ids]);

  const reorderable = ids.length > 1 && !disabled;
  const { drag, listRef, beginDrag, moveDrag, endDrag, clearGesture, keyDown, rowStyle } =
    usePointerReorder<HTMLElement>({
      ids,
      disabled: !reorderable,
      rowSelector: '.harness-block',
      touch: true,
      onReorder: (from, to) => {
        const refuse = refusedRef.current;
        refusedRef.current = false;
        if (!refuse && from !== to) onCommit(moveOrderId(ids, from, to));
      },
    });

  const track = (event: ReactPointerEvent<HTMLButtonElement>) => {
    moveDrag(event);
    if (event.currentTarget.dataset.dragging !== 'true') return;
    const list = listRef.current?.getBoundingClientRect();
    const off = list !== undefined && (event.clientX < list.left || event.clientX > list.right);
    refusedRef.current = off;
    setRefused(off);
  };

  const lifted = drag?.moved ? drag.id : null;
  const holding = lifted !== null && refused;

  return (id, title) => ({
    lifted: id === lifted,
    // A refused drop keeps the other rules where they are.
    style: holding ? undefined : rowStyle(ids.indexOf(id)),
    articleRef: (node: HTMLElement | null) => {
      if (node) listRef.current = node.parentElement;
    },
    leading: (
      <button
        ref={(node) => {
          if (node) gripsRef.current.set(id, node);
          else gripsRef.current.delete(id);
        }}
        type="button"
        className="harness-system-grip"
        aria-label={t('Move {{item}}', { item: title })}
        aria-keyshortcuts="Alt+ArrowUp Alt+ArrowDown"
        title={t('Move {{item}} · drag or Alt + ↑ ↓', { item: title })}
        disabled={!reorderable}
        data-drag-handle={reorderable ? 'grip touch' : undefined}
        data-drag-invalid={lifted === id && refused ? '' : undefined}
        onPointerDown={(event) => {
          refusedRef.current = false;
          setRefused(false);
          beginDrag(event, id);
        }}
        onPointerMove={track}
        onPointerUp={endDrag}
        onPointerCancel={clearGesture}
        onKeyDown={(event) => {
          refusedRef.current = false;
          keyDown(event, id);
          if (event.defaultPrevented) refocusRef.current = id;
        }}
      >
        <GripVertical aria-hidden="true" size={14} />
      </button>
    ),
  });
}

interface InstructionDraftState {
  draft: string;
  labelDraft: string;
  baseBody: string;
  baseLabel: string;
  baseRevision: string;
  conflictFrom: string | null;
}

function syncedDraft(file: InstructionFile): InstructionDraftState {
  return {
    draft: file.body,
    labelDraft: file.label,
    baseBody: file.body,
    baseLabel: file.label,
    baseRevision: file.revision,
    conflictFrom: null,
  };
}

export interface HarnessInstructionRowProps {
  file: InstructionFile;
  title?: string;
  code?: string;
  badges?: ReactNode;
  note?: string;
  disabled?: boolean;
  busy?: boolean;
  radio?: HarnessRowRadio;
  toggle?: HarnessRowToggle;
  drag?: HarnessRowDragProps;
  resetEpoch?: number;
  /** The editor also edits the title, and `onSave` gets it. */
  labelEditable?: boolean;
  onSave: (body: string, expectedRevision: string, label: string) => Promise<HarnessMutationOutcome<InstructionFile>>;
  onReset?: (expectedRevision: string) => Promise<HarnessMutationOutcome<InstructionFile>>;
  onDelete?: (expectedRevision: string) => Promise<HarnessMutationOutcome<void>>;
}

export function HarnessInstructionRow({
  file,
  title,
  code,
  badges,
  note,
  disabled = false,
  busy = false,
  radio,
  toggle,
  drag,
  resetEpoch = 0,
  labelEditable = false,
  onSave,
  onReset,
  onDelete,
}: HarnessInstructionRowProps) {
  const labelId = useId();
  const [expanded, setExpanded] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [state, setState] = useState<InstructionDraftState>(() => syncedDraft(file));
  const latestFileRef = useRef(file);
  latestFileRef.current = file;
  const lastResetEpochRef = useRef(resetEpoch);

  useEffect(() => {
    setState((current) => {
      const unchangedBase =
        current.baseRevision === file.revision && current.baseBody === file.body && current.baseLabel === file.label;
      if (unchangedBase && (expanded || (current.draft === file.body && current.labelDraft === file.label)))
        return current;
      const isDirty =
        current.draft.trim() !== current.baseBody.trim() || current.labelDraft.trim() !== current.baseLabel.trim();
      const adoptConflict =
        current.conflictFrom !== null && (file.revision !== current.conflictFrom || file.body !== current.baseBody);
      if (!expanded || !isDirty || adoptConflict) return syncedDraft(file);
      return current;
    });
  }, [expanded, file]);

  useEffect(() => {
    if (lastResetEpochRef.current === resetEpoch) return;
    lastResetEpochRef.current = resetEpoch;
    setState(syncedDraft(latestFileRef.current));
    setExpanded(false);
  }, [resetEpoch]);

  const rowTitle = title ?? (file.label || file.id);
  const rowBusy = busy || submitting;
  const labelMissing = labelEditable && !state.labelDraft.trim();
  const dirty =
    state.draft.trim() !== state.baseBody.trim() ||
    (labelEditable && state.labelDraft.trim() !== state.baseLabel.trim());
  const valid = state.draft.trim().length > 0 && !labelMissing;

  const adoptLatestOnConflict = () => {
    const latest = latestFileRef.current;
    setState((current) =>
      latest.revision !== current.baseRevision || latest.body !== current.baseBody || latest.label !== current.baseLabel
        ? syncedDraft(latest)
        : { ...current, conflictFrom: current.baseRevision }
    );
  };

  const reconcileOutcome = (outcome: HarnessMutationOutcome<InstructionFile>) => {
    if (outcome.ok && outcome.value) {
      setState(syncedDraft(outcome.value));
      return;
    }
    if (!outcome.ok && outcome.conflict) adoptLatestOnConflict();
  };

  const handleExpandedChange = (next: boolean) => {
    if (next) setState(syncedDraft(file));
    setExpanded(next);
  };

  const handleCancel = () => {
    setState(syncedDraft(file));
    setExpanded(false);
  };

  const handleSave = async () => {
    setSubmitting(true);
    try {
      reconcileOutcome(await onSave(state.draft, state.baseRevision, state.labelDraft.trim()));
    } finally {
      setSubmitting(false);
    }
  };

  const handleReset = async () => {
    if (!onReset) return;
    setSubmitting(true);
    try {
      reconcileOutcome(await onReset(state.baseRevision));
    } finally {
      setSubmitting(false);
    }
  };

  const handleDelete = async () => {
    if (!onDelete) return;
    setSubmitting(true);
    try {
      const outcome = await onDelete(state.baseRevision);
      if (!outcome.ok && outcome.conflict) adoptLatestOnConflict();
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <HarnessAccordionRow
      title={rowTitle}
      code={code}
      badges={badges ?? <InstructionBadges file={badgeFileFor(file)} />}
      disabled={disabled}
      radio={radio}
      toggle={toggle}
      expanded={expanded}
      onExpandedChange={handleExpandedChange}
      {...drag}
    >
      {note && <p className="harness-system-lock-note">{note}</p>}
      <HarnessMarkdownEditor
        value={state.draft}
        onChange={(next) => setState((current) => ({ ...current, draft: next, conflictFrom: null }))}
        ariaLabel={t('{{item}} instructions', { item: rowTitle })}
        header={
          labelEditable ? (
            <div className="harness-field">
              <label htmlFor={labelId} className="harness-field-label">
                {t('Title')}
              </label>
              <input
                id={labelId}
                type="text"
                name="system-rule-label"
                className="harness-input"
                value={state.labelDraft}
                maxLength={80}
                autoComplete="off"
                disabled={rowBusy}
                aria-invalid={labelMissing}
                onChange={(event) => {
                  const labelDraft = event.currentTarget.value;
                  setState((current) => ({ ...current, labelDraft, conflictFrom: null }));
                }}
              />
              {labelMissing && (
                <p className="harness-field-error" role="alert">
                  {t('Enter a title to save.')}
                </p>
              )}
            </div>
          ) : undefined
        }
        bodyLabel={labelEditable ? t('Rule content') : undefined}
        dirty={dirty}
        valid={valid}
        busy={rowBusy}
        onSave={handleSave}
        onCancel={handleCancel}
        onReset={onReset && file.userOverride ? handleReset : undefined}
        resetDescription={t('{{item}} instructions return to the built-in text. Your edits are removed.', {
          item: rowTitle,
        })}
        onDelete={onDelete ? handleDelete : undefined}
        deleteTitle={t('Delete custom rule?')}
        deleteDescription={t('{{item}} will be permanently removed.', { item: rowTitle })}
      />
    </HarnessAccordionRow>
  );
}

interface SystemRuleForm {
  label: string;
  body: string;
}

const EMPTY_RULE_FORM: SystemRuleForm = { label: '', body: '' };

export function HarnessSystemPanel(context: PanelContext) {
  const controller = useHarnessController(context, { loadTools: true });
  const [previewOpen, setPreviewOpen] = useState(false);
  const [resetEpoch, setResetEpoch] = useState(0);
  const [addOpen, setAddOpen] = useState(false);
  const [addForm, setAddForm] = useState<SystemRuleForm>(EMPTY_RULE_FORM);
  const [submitAttempted, setSubmitAttempted] = useState(false);
  const [creating, setCreating] = useState(false);
  const addTitleId = useId();
  const addBodyId = useId();

  const profile = record(context.data.profile);
  const profileError = sectionError(context.data, 'profile');
  const languageOptions = useMemo(
    () =>
      rows(profile.languages).map((entry) => ({
        value: String(entry.id || entry.value || 'system'),
        label: t(label(entry)),
      })),
    [profile.languages]
  );

  const featureBlockedTools = useMemo(
    () => new Set(controller.tools.filter((tool) => tool.featureBlocked).map((tool) => tool.id.trim().toLowerCase())),
    [controller.tools]
  );

  const rawShared = controller.filesFor('shared');
  const sharedFiles = useMemo(
    () => applyBlockOrder(rawShared, controller.meta.order.shared, (file) => file.id),
    [controller.meta.order.shared, rawShared]
  );
  const sharedIds = useMemo(() => sharedFiles.map((file) => file.id), [sharedFiles]);
  const dragProps = useHarnessRowReorder(
    sharedIds,
    (next) => void controller.saveGroupOrder('shared', next),
    controller.resetting
  );

  const canReset =
    sharedFiles.some((file) => file.userOverride) ||
    controller.meta.disabledBlocks.some((key) => key.startsWith('shared/')) ||
    Boolean(controller.meta.order.shared?.length);

  const handleResetCategory = async () => {
    const result = await controller.resetCategory('system');
    if (result) setResetEpoch((value) => value + 1);
  };

  const openAddModal = () => {
    setAddForm(EMPTY_RULE_FORM);
    setSubmitAttempted(false);
    setAddOpen(true);
  };

  const closeAddModal = () => {
    if (creating) return;
    setAddOpen(false);
  };

  const addTitleMissing = !addForm.label.trim();
  const addBodyMissing = !addForm.body.trim();

  const handleCreate = async () => {
    setSubmitAttempted(true);
    if (addTitleMissing || addBodyMissing || creating) return;
    setCreating(true);
    try {
      const outcome = await controller.saveSystemRule({ label: addForm.label.trim(), body: addForm.body });
      if (outcome.ok) setAddOpen(false);
    } finally {
      setCreating(false);
    }
  };

  const addTitleError = submitAttempted && addTitleMissing ? t('Enter a title.') : undefined;
  const addBodyError = submitAttempted && !addTitleMissing && addBodyMissing ? t('Enter instructions.') : undefined;

  return (
    <HarnessPageShell
      category="system"
      canReset={canReset}
      busy={controller.busy}
      onReset={handleResetCategory}
      preview={
        previewOpen ? (
          <HarnessSystemPreview fetchPreview={controller.fetchPreview} onBack={() => setPreviewOpen(false)} />
        ) : undefined
      }
      error={controller.error}
      onRetry={() => void controller.reload()}
    >
      <Group
        title={t('Common settings')}
        actions={
          <button type="button" className="harness-system-preview-btn" onClick={() => setPreviewOpen(true)}>
            {t('Preview')}
            <ArrowRight aria-hidden="true" size={14} />
          </button>
        }
      >
        {profileError ? (
          <ErrorNotice failed={t("Couldn't load profile settings.")} error={profileError} role="status" />
        ) : (
          <SelectRow
            title={t('Language')}
            value={String(profile.language || 'system')}
            disabled={controller.busy}
            options={languageOptions}
            onChange={(language) => void context.run('setProfile', [{ language }])}
          />
        )}
      </Group>
      <Group
        title={t('System rules')}
        actions={
          <HarnessAddButton ariaLabel={t('Add system rule')} disabled={controller.busy} onClick={openAddModal} />
        }
      >
        {sharedFiles.length === 0 ? (
          <ListEmpty
            loading={controller.loading}
            text={controller.loading ? t('Loading rules…') : t('No system rules available.')}
          />
        ) : (
          sharedFiles.map((file) => {
            const blockDisabled = controller.isBlockDisabled('shared', file.id);
            const lockReason = ruleLockReason(file, controller.meta, featureBlockedTools);
            const locked = lockReason !== undefined;
            const awaitingTools =
              Boolean(file.tools?.length) && (controller.loadingTools || Boolean(controller.toolsError));
            const checked = locked ? false : !blockDisabled;
            const title = sharedRuleTitle(file);
            let statusBadge: ReactNode = null;
            let lockNote: string | undefined;
            if (lockReason === 'feature-off') {
              statusBadge = <span className="settings-status settings-status--warning">{t('Feature off')}</span>;
              lockNote = t('Excluded from the prompt while the feature is off.');
            } else if (lockReason === 'tool-off') {
              statusBadge = <span className="settings-status">{t('Tool off')}</span>;
              lockNote = t('Excluded from the prompt while the tool is off.');
            }
            return (
              <HarnessInstructionRow
                key={file.id}
                file={file}
                title={title}
                code={ruleCondition(file)}
                badges={
                  statusBadge || file.custom ? (
                    <>
                      <InstructionBadges file={badgeFileFor(file.custom ? { ...file, modified: false } : file)} />
                      {file.custom && <span className="settings-status">{t('Custom')}</span>}
                      {statusBadge}
                    </>
                  ) : undefined
                }
                note={lockNote}
                disabled={locked || blockDisabled}
                busy={controller.busy}
                resetEpoch={resetEpoch}
                drag={dragProps(file.id, title)}
                toggle={{
                  checked,
                  disabled: controller.busy || locked || awaitingTools,
                  hideInactive: locked,
                  optimistic: false,
                  onChange: (enabled) => void controller.toggleBlock('shared', file.id, enabled),
                }}
                labelEditable={file.custom}
                onSave={(body, expectedRevision, ruleLabel) =>
                  file.custom
                    ? controller.saveSystemRule({ id: file.id, label: ruleLabel, body, expectedRevision })
                    : controller.saveInstruction({ group: 'shared', id: file.id, body, expectedRevision })
                }
                onReset={
                  file.custom
                    ? undefined
                    : (expectedRevision) => controller.resetInstruction('shared', file.id, expectedRevision)
                }
                onDelete={
                  file.custom ? (expectedRevision) => controller.deleteSystemRule(file.id, expectedRevision) : undefined
                }
              />
            );
          })
        )}
      </Group>
      <HarnessModalDialog
        open={addOpen}
        title={t('Add system rule')}
        className="harness-core-model-dialog"
        onClose={closeAddModal}
        onSubmit={() => void handleCreate()}
        footer={
          <>
            <span className="harness-core-model-note">{t('Applies from the next request')}</span>
            <ActionButton disabled={creating} onClick={closeAddModal}>
              {t('Cancel')}
            </ActionButton>
            <button type="submit" className="settings-action primary" disabled={creating}>
              {t('Add')}
            </button>
          </>
        }
      >
        <div className="harness-field">
          <label htmlFor={addTitleId} className="harness-field-label">
            {t('Title')}
          </label>
          <input
            id={addTitleId}
            type="text"
            name="system-rule-label"
            className="harness-input"
            value={addForm.label}
            placeholder={t('e.g. Write commit messages in Korean')}
            maxLength={80}
            autoComplete="off"
            disabled={creating}
            aria-invalid={Boolean(addTitleError)}
            onChange={(event) => {
              const ruleLabel = event.currentTarget.value;
              setAddForm((current) => ({ ...current, label: ruleLabel }));
            }}
          />
          {addTitleError && (
            <p className="harness-field-error" role="alert">
              {addTitleError}
            </p>
          )}
        </div>
        <div className="harness-field">
          <label htmlFor={addBodyId} className="harness-field-label">
            {t('Rule content')}
          </label>
          <textarea
            id={addBodyId}
            name="system-rule-body"
            className="harness-textarea"
            value={addForm.body}
            rows={4}
            placeholder={t('Enter a rule to apply to every request.')}
            spellCheck={false}
            disabled={creating}
            onChange={(event) => {
              const body = event.currentTarget.value;
              setAddForm((current) => ({ ...current, body }));
            }}
          />
          {addBodyError && (
            <p className="harness-field-error" role="alert">
              {addBodyError}
            </p>
          )}
        </div>
      </HarnessModalDialog>
    </HarnessPageShell>
  );
}

import { ArrowRight, GripVertical } from 'lucide-react';
import {
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
  type Ref,
  useCallback,
  useEffect,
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
import { Group, ListEmpty, SelectRow } from './capability-controls';
import { label, type PanelContext, rows, sectionError } from './capability-data';
import {
  HarnessAccordionRow,
  HarnessMarkdownEditor,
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

export interface HarnessRowDragProps {
  leading: ReactNode;
  articleRef: Ref<HTMLElement>;
  dragging: boolean;
  dropPosition?: 'before' | 'after';
}

/** Pointer drag on a grip (works for touch too) plus Alt+Up/Down on the focused grip; a drop commits the new order. */
export function useHarnessRowReorder(
  ids: readonly string[],
  onCommit: (next: string[]) => void,
  disabled = false
): (id: string, title: string) => HarnessRowDragProps {
  const rowsRef = useRef(new Map<string, HTMLElement>());
  const gripsRef = useRef(new Map<string, HTMLButtonElement>());
  const idsRef = useRef(ids);
  idsRef.current = ids;
  const onCommitRef = useRef(onCommit);
  onCommitRef.current = onCommit;
  const stopRef = useRef<(() => void) | null>(null);
  const refocusRef = useRef<string | null>(null);
  const [drag, setDrag] = useState<{ id: string; target: number } | null>(null);

  useEffect(() => () => stopRef.current?.(), []);

  useEffect(() => {
    const id = refocusRef.current;
    if (!id || !ids.includes(id)) return;
    refocusRef.current = null;
    gripsRef.current.get(id)?.focus();
  }, [ids]);

  const commit = (from: number, to: number) => {
    const current = idsRef.current;
    if (from === to || to < 0 || to >= current.length) return;
    onCommitRef.current(moveOrderId(current, from, to));
  };

  const targetFor = (from: number, row: HTMLElement, clientX: number, clientY: number) => {
    const list = row.parentElement?.getBoundingClientRect();
    if (list && (clientX < list.left || clientX > list.right)) return from;
    const current = idsRef.current;
    for (const [index, id] of current.entries()) {
      const head = rowsRef.current.get(id)?.firstElementChild;
      if (!head) continue;
      const rect = head.getBoundingClientRect();
      if (clientY < rect.top + rect.height / 2) return index > from ? index - 1 : index;
    }
    return current.length - 1;
  };

  const startDrag = (event: ReactPointerEvent<HTMLButtonElement>, id: string) => {
    if (disabled || event.button !== 0 || stopRef.current) return;
    const from = idsRef.current.indexOf(id);
    const row = rowsRef.current.get(id);
    if (from < 0 || !row) return;
    event.preventDefault();
    const pointerId = event.pointerId;
    let target = from;
    setDrag({ id, target });
    const track = (move: PointerEvent) => {
      if (move.pointerId !== pointerId) return;
      target = targetFor(from, row, move.clientX, move.clientY);
      setDrag((current) => (current?.target === target ? current : { id, target }));
    };
    const release = (up: PointerEvent) => {
      if (up.pointerId !== pointerId) return;
      track(up);
      stop();
      commit(from, target);
    };
    const stop = () => {
      window.removeEventListener('pointermove', track);
      window.removeEventListener('pointerup', release);
      window.removeEventListener('pointercancel', stop);
      window.removeEventListener('blur', stop);
      stopRef.current = null;
      setDrag(null);
    };
    stopRef.current = stop;
    window.addEventListener('pointermove', track);
    window.addEventListener('pointerup', release);
    window.addEventListener('pointercancel', stop);
    window.addEventListener('blur', stop);
  };

  const handleKey = (event: ReactKeyboardEvent<HTMLButtonElement>, id: string) => {
    if (disabled || !event.altKey || (event.key !== 'ArrowUp' && event.key !== 'ArrowDown')) return;
    event.preventDefault();
    stopRef.current?.();
    const from = idsRef.current.indexOf(id);
    refocusRef.current = id;
    commit(from, from + (event.key === 'ArrowUp' ? -1 : 1));
  };

  const fromIndex = drag ? ids.indexOf(drag.id) : -1;
  return (id, title) => {
    const index = ids.indexOf(id);
    const dropTarget = drag && drag.target !== fromIndex && drag.target === index;
    return {
      articleRef: (node: HTMLElement | null) => {
        if (node) rowsRef.current.set(id, node);
        else rowsRef.current.delete(id);
      },
      dragging: drag?.id === id,
      dropPosition: dropTarget ? (drag.target > fromIndex ? 'after' : 'before') : undefined,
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
          disabled={disabled || ids.length < 2}
          onPointerDown={(event) => startDrag(event, id)}
          onKeyDown={(event) => handleKey(event, id)}
        >
          <GripVertical aria-hidden="true" size={14} />
        </button>
      ),
    };
  };
}

interface InstructionDraftState {
  draft: string;
  baseBody: string;
  baseRevision: string;
  conflictFrom: string | null;
}

function syncedDraft(file: InstructionFile): InstructionDraftState {
  return {
    draft: file.body,
    baseBody: file.body,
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
  onSave: (body: string, expectedRevision: string) => Promise<HarnessMutationOutcome<InstructionFile>>;
  onReset?: (expectedRevision: string) => Promise<HarnessMutationOutcome<InstructionFile>>;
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
  onSave,
  onReset,
}: HarnessInstructionRowProps) {
  const [expanded, setExpanded] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [state, setState] = useState<InstructionDraftState>(() => syncedDraft(file));
  const latestFileRef = useRef(file);
  latestFileRef.current = file;
  const lastResetEpochRef = useRef(resetEpoch);

  useEffect(() => {
    setState((current) => {
      const unchangedBase = current.baseRevision === file.revision && current.baseBody === file.body;
      if (unchangedBase && (expanded || current.draft === file.body)) return current;
      const isDirty = current.draft.trim() !== current.baseBody.trim();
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
  const dirty = state.draft.trim() !== state.baseBody.trim();
  const valid = state.draft.trim().length > 0;

  const reconcileOutcome = (outcome: HarnessMutationOutcome<InstructionFile>) => {
    if (outcome.ok && outcome.value) {
      setState(syncedDraft(outcome.value));
      return;
    }
    if (!outcome.ok && outcome.conflict) {
      const latest = latestFileRef.current;
      setState((current) =>
        latest.revision !== current.baseRevision || latest.body !== current.baseBody
          ? syncedDraft(latest)
          : { ...current, conflictFrom: current.baseRevision }
      );
    }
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
      reconcileOutcome(await onSave(state.draft, state.baseRevision));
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
        dirty={dirty}
        valid={valid}
        busy={rowBusy}
        onSave={handleSave}
        onCancel={handleCancel}
        onReset={onReset && file.userOverride ? handleReset : undefined}
        resetDescription={t('{{item}} instructions return to the built-in text. Your edits are removed.', {
          item: rowTitle,
        })}
      />
    </HarnessAccordionRow>
  );
}

export function HarnessSystemPanel(context: PanelContext) {
  const controller = useHarnessController(context, { loadTools: true });
  const [previewOpen, setPreviewOpen] = useState(false);
  const [resetEpoch, setResetEpoch] = useState(0);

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
    controller.busy
  );

  const canReset =
    sharedFiles.some((file) => file.userOverride) ||
    controller.meta.disabledBlocks.some((key) => key.startsWith('shared/')) ||
    Boolean(controller.meta.order.shared?.length);

  const handleResetCategory = async () => {
    const result = await controller.resetCategory('system');
    if (result) setResetEpoch((value) => value + 1);
  };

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
      <Group title={t('System rules')}>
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
                  statusBadge ? (
                    <>
                      <InstructionBadges file={badgeFileFor(file)} />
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
                onSave={(body, expectedRevision) =>
                  controller.saveInstruction({ group: 'shared', id: file.id, body, expectedRevision })
                }
                onReset={(expectedRevision) => controller.resetInstruction('shared', file.id, expectedRevision)}
              />
            );
          })
        )}
      </Group>
    </HarnessPageShell>
  );
}

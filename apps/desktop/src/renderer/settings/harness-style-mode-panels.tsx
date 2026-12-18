import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';

import { ErrorNotice } from '../ErrorNotice';
import type { Snapshot } from '../desktop-types';
import { showLocalizedErrorToast } from '../desktop-toasts';
import { t } from '../i18n';
import { publishInheritedOrchestrationMode, useInheritedOrchestrationMode } from '../orchestration-mode-store';
import { record } from '../record-utils';
import { defaultSessionLaneStore, useSessionLaneSelector } from '../session-lane-store';
import { Group, ListEmpty } from './capability-controls';
import { type PanelContext, rows, sectionError, sectionLoaded } from './capability-data';
import { HarnessAccordionRow, HarnessMarkdownEditor, HarnessPageShell, type HarnessRowRadio } from './harness-shared';
import { type HarnessMutationOutcome, useHarnessController } from './harness-state';
import { HarnessInstructionRow } from './harness-system-panel';
import type { InstructionFile } from './harness-types';
import { InstructionBadges } from './instruction-editor';
import './harness-panels-core.css';

const selectOrchestrationMode = (snapshot: Snapshot | null): string =>
  typeof snapshot?.orchestrationMode === 'string' ? snapshot.orchestrationMode : '';

const OUTPUT_STYLE_IDS = ['detailed', 'simple', 'minimal', 'extreme-minimal'] as const;
type OutputStyleId = (typeof OUTPUT_STYLE_IDS)[number];

function outputStyleLabel(id: OutputStyleId): string {
  switch (id) {
    case 'detailed':
      return 'Detailed';
    case 'simple':
      return 'Simple';
    case 'minimal':
      return 'Minimal';
    case 'extreme-minimal':
      return 'Extreme Minimal';
  }
}

const DELEGATION_MODES = ['none', 'focused', 'balanced', 'swarm'] as const;
type DelegationMode = (typeof DELEGATION_MODES)[number];

function formatDelegationLabel(localized: string, english: string): string {
  return localized === english ? english : `${localized} · ${english}`;
}

function delegationModeLabel(mode: DelegationMode): string {
  switch (mode) {
    case 'none':
      return formatDelegationLabel(t('Solo'), 'Solo');
    case 'focused':
      return formatDelegationLabel(t('Assisted'), 'Assisted');
    case 'balanced':
      return formatDelegationLabel(t('Collaborative'), 'Collaborative');
    case 'swarm':
      return formatDelegationLabel(t('Swarm'), 'Swarm');
  }
}

function useSelectionSection(data: PanelContext['data'], key: 'outputStyles' | 'orchestrationMode') {
  const loaded = sectionLoaded(data, key);
  const error = sectionError(data, key);
  const value = data[key];
  // Failed sweeps replace the whole section, including the IDs of custom style editors.
  const [lastRead, setLastRead] = useState(() => (loaded ? { value } : undefined));
  if (loaded && (!lastRead || !Object.is(lastRead.value, value))) setLastRead({ value });
  const stale = Boolean(error && lastRead);
  return { loaded, error, stale, value: stale ? lastRead?.value : value };
}

export function HarnessOutputStylePanel(context: PanelContext) {
  const controller = useHarnessController(context);
  const [resetEpoch, setResetEpoch] = useState(0);
  const radioName = `${useId()}-output-style`;
  const styles = useSelectionSection(context.data, 'outputStyles');
  const output = record(styles.value);
  const styleRows = useMemo(() => rows(record(styles.value), 'styles'), [styles.value]);
  const styleBusy = controller.busy || styles.stale;
  const activeStyle = String(record(output.current).id || output.configured || '');

  const styleById = useMemo(() => {
    const map = new Map<string, Record<string, unknown>>();
    for (const row of styleRows) {
      const id = String(row.id || '').trim();
      if (id && !map.has(id)) map.set(id, row);
    }
    return map;
  }, [styleRows]);

  const styleFiles = controller.filesFor('outputStyle');
  const commonFile = controller.fileFor('outputStyle', 'common');

  const visibleStyles = useMemo(() => {
    const known = new Set<string>(OUTPUT_STYLE_IDS);
    const orderedIds: string[] = [...OUTPUT_STYLE_IDS];
    for (const id of styleById.keys()) {
      if (id !== 'common' && !known.has(id)) orderedIds.push(id);
    }
    return orderedIds.flatMap((id) => {
      const row = styleById.get(id);
      const file = controller.fileFor('outputStyle', id);
      if (!row && !file) return [];
      const rowLabel = row ? String(row.label || row.title || row.name || '').trim() : '';
      const title = known.has(id) ? outputStyleLabel(id as OutputStyleId) : rowLabel || file?.label || id;
      return [{ id, title, file }];
    });
  }, [controller, styleById]);

  const canReset =
    styleFiles.some((file) => file.userOverride) ||
    controller.meta.disabledBlocks.some((key) => key.startsWith('outputStyle/')) ||
    Boolean(controller.meta.order.outputStyle?.length);

  const handleResetCategory = async () => {
    if (styles.stale) return;
    const result = await controller.resetCategory('style');
    if (result) setResetEpoch((value) => value + 1);
  };

  return (
    <HarnessPageShell
      category="style"
      canReset={canReset && !styles.stale}
      busy={controller.busy}
      onReset={handleResetCategory}
      error={controller.error}
      onRetry={() => void controller.reload()}
    >
      {styles.error && (
        <ErrorNotice failed={t("Couldn't load output styles.")} error={styles.error} role="status" />
      )}
      {(!styles.error || styles.stale) && (
        <Group title={t('Response style')}>
          {visibleStyles.length === 0 ? (
            <ListEmpty text={styles.loaded ? t('No output styles available.') : t('Loading output styles…')} />
          ) : (
            visibleStyles.map(({ id, title, file }) => {
              const radio = {
                name: radioName,
                checked: activeStyle === id,
                disabled: styleBusy,
                label: title,
                onSelect: () => {
                  if (styleBusy || activeStyle === id) return;
                  void context.run('setOutputStyle', [id]);
                },
              };
              if (!file) {
                return <HarnessAccordionRow key={id} title={title} radio={radio} collapsible={false} />;
              }
              return (
                <HarnessInstructionRow
                  key={id}
                  file={file}
                  title={title}
                  busy={styleBusy}
                  resetEpoch={resetEpoch}
                  radio={radio}
                  onSave={(body, expectedRevision) =>
                    controller.saveInstruction({ group: 'outputStyle', id: file.id, body, expectedRevision })
                  }
                  onReset={async (expectedRevision) => {
                    if (styles.stale) return { ok: false, conflict: false };
                    return controller.resetInstruction('outputStyle', file.id, expectedRevision);
                  }}
                />
              );
            })
          )}
        </Group>
      )}
      {commonFile && (
        <Group title={t('Shared output format')}>
          <HarnessInstructionRow
            file={commonFile}
            title={t('Shared output format')}
            busy={controller.busy}
            resetEpoch={resetEpoch}
            onSave={(body, expectedRevision) =>
              controller.saveInstruction({ group: 'outputStyle', id: commonFile.id, body, expectedRevision })
            }
            onReset={(expectedRevision) => controller.resetInstruction('outputStyle', commonFile.id, expectedRevision)}
          />
        </Group>
      )}
    </HarnessPageShell>
  );
}

type DelegationScope = 'default' | 'session';

interface DelegationDraftState {
  draft: string;
  baseBody: string;
  baseRevision: string;
  conflictFrom: string | null;
}

function syncedDelegationDraft(file: InstructionFile): DelegationDraftState {
  return { draft: file.body, baseBody: file.body, baseRevision: file.revision, conflictFrom: null };
}

function DelegationModeRow({
  file,
  title,
  busy,
  canReset,
  resetEpoch,
  radio,
  onSave,
  onReset,
}: {
  file: InstructionFile;
  title: string;
  busy: boolean;
  canReset: boolean;
  resetEpoch: number;
  radio: HarnessRowRadio;
  onSave: (body: string, expectedRevision: string) => Promise<HarnessMutationOutcome<InstructionFile>>;
  onReset: (expectedRevision: string) => Promise<HarnessMutationOutcome<InstructionFile>>;
}) {
  const [expanded, setExpanded] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [state, setState] = useState<DelegationDraftState>(() => syncedDelegationDraft(file));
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
      if (!expanded || !isDirty || adoptConflict) return syncedDelegationDraft(file);
      return current;
    });
  }, [expanded, file]);

  useEffect(() => {
    if (lastResetEpochRef.current === resetEpoch) return;
    lastResetEpochRef.current = resetEpoch;
    setState(syncedDelegationDraft(latestFileRef.current));
    setExpanded(false);
  }, [resetEpoch]);

  const reconcile = (outcome: HarnessMutationOutcome<InstructionFile>) => {
    if (outcome.ok && outcome.value) {
      setState(syncedDelegationDraft(outcome.value));
      return;
    }
    if (!outcome.ok && outcome.conflict) {
      const latest = latestFileRef.current;
      setState((current) =>
        latest.revision !== current.baseRevision || latest.body !== current.baseBody
          ? syncedDelegationDraft(latest)
          : { ...current, conflictFrom: current.baseRevision }
      );
    }
  };

  const rowBusy = busy || submitting;
  return (
    <HarnessAccordionRow
      title={title}
      badges={<InstructionBadges file={{ ...file, group: 'delegation' }} />}
      radio={radio}
      radioPlacement="end"
      expanded={expanded}
      onExpandedChange={(next) => {
        if (next) setState(syncedDelegationDraft(file));
        setExpanded(next);
      }}
    >
      <HarnessMarkdownEditor
        value={state.draft}
        onChange={(next) => setState((current) => ({ ...current, draft: next, conflictFrom: null }))}
        ariaLabel={t('{{item}} instructions', { item: title })}
        dirty={state.draft.trim() !== state.baseBody.trim()}
        valid={state.draft.trim().length > 0}
        busy={rowBusy}
        onSave={async () => {
          setSubmitting(true);
          try {
            reconcile(await onSave(state.draft, state.baseRevision));
          } finally {
            setSubmitting(false);
          }
        }}
        onCancel={() => {
          setState(syncedDelegationDraft(file));
          setExpanded(false);
        }}
        onReset={async () => {
          setSubmitting(true);
          try {
            reconcile(await onReset(state.baseRevision));
          } finally {
            setSubmitting(false);
          }
        }}
        canReset={canReset}
        resetDescription={t('{{item}} instructions return to the built-in text. Your edits are removed.', {
          item: title,
        })}
      />
    </HarnessAccordionRow>
  );
}

export function HarnessDelegationPanel(context: PanelContext) {
  const controller = useHarnessController(context);
  const [scope, setScope] = useState<DelegationScope>('default');
  const [switchingSession, setSwitchingSession] = useState(false);
  const [sessionModeOverride, setSessionModeOverride] = useState<string | null>(null);
  const [syncedDefaultMode, setSyncedDefaultMode] = useState<string | null>(null);
  const [resetEpoch, setResetEpoch] = useState(0);
  const radioName = `${useId()}-delegation-mode`;

  const snapshot = context.snapshot;
  const snapshotSessionId = typeof snapshot?.sessionId === 'string' ? snapshot.sessionId.trim() : '';
  const sessionId = context.sessionId?.trim() ?? snapshotSessionId;
  const laneMode = useSessionLaneSelector(
    sessionId,
    selectOrchestrationMode,
    defaultSessionLaneStore,
    Object.is,
    Boolean(sessionId && context.active !== false)
  );
  const snapshotMode = laneMode || (snapshotSessionId === sessionId ? snapshot?.orchestrationMode : undefined);
  const hasSessionScope = Boolean(sessionId && context.api?.invokeCapability);
  const effectiveScope: DelegationScope = hasSessionScope ? scope : 'default';

  // A reply belongs to this visit to the lane, even if navigation later returns to the same ID and mode.
  const binding = useRef<{ sessionId: string; snapshotMode?: string } | null>(null);
  useLayoutEffect(() => {
    binding.current = { sessionId, snapshotMode };
    setSessionModeOverride(null);
    setSwitchingSession(false);
    return () => {
      binding.current = null;
    };
  }, [sessionId, snapshotMode]);

  const modes = useSelectionSection(context.data, 'orchestrationMode');
  const inheritedMode = useInheritedOrchestrationMode(false);
  const lastInheritedRef = useRef(inheritedMode);
  // biome-ignore lint/correctness/useExhaustiveDependencies: a fresh read replaces the synced default
  useEffect(() => {
    setSyncedDefaultMode(null);
  }, [modes.error, modes.value]);
  useEffect(() => {
    if (inheritedMode === lastInheritedRef.current) return;
    lastInheritedRef.current = inheritedMode;
    if (context.active !== false && inheritedMode && !modes.error) setSyncedDefaultMode(inheritedMode);
  }, [context.active, inheritedMode, modes.error]);
  useEffect(() => {
    if (context.active === false) return undefined;
    const subscribe = (
      context.api as { subscribeOrchestrationModeChanged?: (listener: (change: { mode: string }) => void) => () => void }
    )?.subscribeOrchestrationModeChanged;
    const hostSubscribe = subscribe ?? window.mixdogDesktop?.subscribeOrchestrationModeChanged;
    return hostSubscribe?.((change) => {
      if (typeof change?.mode === 'string' && change.mode) setSyncedDefaultMode(change.mode);
    });
  }, [context.active, context.api]);
  const defaultMode = syncedDefaultMode ?? (typeof modes.value === 'string' ? modes.value : '');
  const activeMode = effectiveScope === 'session' ? (sessionModeOverride ?? (snapshotMode || defaultMode)) : defaultMode;
  const busy = controller.busy || switchingSession;
  const modeBusy = busy || modes.stale;

  const modeFiles = controller.filesFor('delegation');
  const canReset =
    modeFiles.some((file) => file.userOverride) ||
    controller.meta.disabledBlocks.some((key) => key.startsWith('delegation/')) ||
    Boolean(controller.meta.order.delegation?.length);

  const handleSelectMode = async (mode: DelegationMode) => {
    if (modeBusy || mode === activeMode) return;
    if (effectiveScope === 'session') {
      const target = binding.current;
      if (!context.api.invokeCapability || !target?.sessionId) return;
      setSwitchingSession(true);
      try {
        const result = await context.api.invokeCapability({
          capability: 'setOrchestrationMode',
          args: [mode, { scope: 'session' }],
          sessionId: target.sessionId,
        });
        if (binding.current !== target) return;
        const reply = result.snapshot;
        setSessionModeOverride(reply?.sessionId === target.sessionId ? reply.orchestrationMode ?? mode : mode);
      } catch (reason) {
        if (binding.current === target) showLocalizedErrorToast(reason, { scope: 'harness' });
      } finally {
        if (binding.current === target) setSwitchingSession(false);
      }
      return;
    }
    const result = await context.run('setOrchestrationMode', [mode]);
    if (result !== undefined) publishInheritedOrchestrationMode(mode);
  };

  const handleResetCategory = async () => {
    if (modes.stale) return;
    const result = await controller.resetCategory('mode');
    if (result) setResetEpoch((value) => value + 1);
  };

  return (
    <HarnessPageShell
      category="mode"
      canReset={canReset && !modes.stale}
      busy={busy}
      onReset={handleResetCategory}
      leadingActions={
        hasSessionScope ? (
          // biome-ignore lint/a11y/useSemanticElements: segmented button group; fieldset default border/padding breaks the control layout.
          <div className="mx-segmented harness-core-segment" role="group" aria-label={t('Scope')}>
            <button
              type="button"
              aria-pressed={effectiveScope === 'default'}
              disabled={busy}
              onClick={() => setScope('default')}
            >
              {t('Default value')}
            </button>
            <button
              type="button"
              aria-pressed={effectiveScope === 'session'}
              disabled={busy}
              onClick={() => setScope('session')}
            >
              {t('Current session')}
            </button>
          </div>
        ) : undefined
      }
      error={controller.error}
      onRetry={() => void controller.reload()}
    >
      {modes.error && (
        <ErrorNotice failed={t("Couldn't load delegation mode.")} error={modes.error} role="status" />
      )}
      {(!modes.error || modes.stale) && (
        <Group title={t('Delegation mode source')}>
          {DELEGATION_MODES.map((mode) => {
            const file = controller.fileFor('delegation', mode);
            const title = delegationModeLabel(mode);
            const radio = {
              name: radioName,
              checked: activeMode === mode,
              disabled: modeBusy,
              label: title,
              onSelect: () => void handleSelectMode(mode),
            };
            if (!file) {
              return <HarnessAccordionRow key={mode} title={title} radio={radio} radioPlacement="end" collapsible={false} />;
            }
            return (
              <DelegationModeRow
                key={mode}
                file={file}
                title={title}
                busy={modeBusy}
                canReset={file.userOverride && !modes.stale}
                resetEpoch={resetEpoch}
                radio={radio}
                onSave={(body, expectedRevision) =>
                  controller.saveInstruction({ group: 'delegation', id: file.id, body, expectedRevision })
                }
                onReset={async (expectedRevision) => {
                  if (modes.stale) return { ok: false, conflict: false };
                  return controller.resetInstruction('delegation', file.id, expectedRevision);
                }}
              />
            );
          })}
        </Group>
      )}
    </HarnessPageShell>
  );
}

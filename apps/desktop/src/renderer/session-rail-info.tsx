// The session panel's Info category (project, branch, model, workflow,
// delegation and usage, each row opening the composer's own picker as a popup
// under it) and its Context category.
import { Activity, CalendarClock, Folder, FoldVertical, GitBranch, ListTree, Users, Workflow, X } from 'lucide-react';
import { type ComponentProps, type ReactNode, useEffect, useMemo, useRef, useState } from 'react';
import type {
  DesktopOrchestrationMode,
  DesktopProjectSummary,
  DesktopSessionWorkspace,
  DesktopWorkflowState,
} from '../shared/contract';
import { agentIdOfHomeSession } from '../shared/core-src/runtime/agent/orchestrator/session/agent-home.mjs';
import { roomIdOfSession } from '../shared/core-src/runtime/agent/orchestrator/session/agent-room.mjs';
import { ServerAccountBadge, useAgentChatRouteApplied } from './ComposerFooter';
import { ComposerRouteChoices } from './composer-route-choices';
import { ComposerRoutineReadout } from './composer-routine-readout';
import { compactTokens, contextMix, isAgentSession, rankContextCategories } from './ContextBody';
import { projectContextChoice } from './composer-support';
import { FittedReadout, liveTokensPerSecond, usageWithCostVariants } from './composer-usage-readout';
import type { Snapshot } from './desktop-types';
import { t } from './i18n';
import { BranchChip } from './BranchChip';
import { ModelSelector, useDraftRouteChoices } from './model-controls';
import { showLocalizedErrorToast } from './notifications';
import { OpenSelect } from './OpenSelect';
import { projectIdentity } from './project-catalog-cache';
import { RendererLruCache } from './renderer-lru-cache';
import type { RouteSessionChoice } from './route-editor-panes';
import { openOnArrow, RailPickMark, RailSection } from './session-rail-parts';
import { onSessionCompactEpochAdvance, sessionCompactEpoch, useSessionCompactEpoch } from './session-glance-store';
import { groupProjectSessions } from './session-sidebar-sections';
import { sessionProjectMove } from './session-project-move';
import { defaultSessionLaneStore, useSessionLane } from './session-lane-store';
import { useContextUsage } from './transcript-status';
import { BranchIslandSegment } from './WorktreeIslandSegment';
import type { ComposerIslandFlash } from './ComposerIsland';

export type RailModelProps = Omit<
  ComponentProps<typeof ModelSelector>,
  'answersModelPickerRequests' | 'sheetAlign' | 'sheetPlacement' | 'sessionChoices' | 'triggerRowLabel'
>;

const NEW_PROJECT = '\u0000new-project';

/** The Project row: the composer's project select as a row of the panel (no
 *  project, a project and, where adding is offered, a new one). */
function RailProjectSelect({
  projects,
  projectPath,
  projectLabel,
  disabled = false,
  trailing,
  onClear,
  onSelect,
  onAddProject,
}: {
  projects: DesktopProjectSummary[];
  projectPath: string;
  projectLabel: string;
  disabled?: boolean;
  trailing?: ReactNode;
  onClear(): void;
  onSelect(path: string): void;
  onAddProject?: (onAdded?: (projectPath: string) => void) => void;
}) {
  const choice = projectContextChoice({
    projects,
    activePath: projectPath,
    activeLabel: projectLabel,
    onClear,
    onSelect,
  });
  const options = onAddProject
    ? [...choice.options, { value: NEW_PROJECT, label: t('New project…'), separatorBefore: true }]
    : choice.options;
  return (
    <OpenSelect
      className="session-rail-select"
      menuWidth="anchor"
      ariaLabel={t('Project')}
      tooltip={t('Select project')}
      leading={<Folder size={14} aria-hidden="true" />}
      trailing={trailing}
      value={choice.value}
      displayValue={choice.label || t('No project')}
      disabled={disabled}
      options={options}
      onChange={(next) => (next === NEW_PROJECT ? onAddProject?.(onSelect) : choice.pick(next))}
    />
  );
}

/** A session's Project row: a pick moves the session. A move the core keeps
 *  for the end of a turn shows as pending (and can be cancelled); one it
 *  could not carry out says why. */
function ProjectRow({
  sessionId,
  workspace,
  projectPath,
  projectLabel,
  projects,
  onMoveSessionToProject,
  onAddProject,
}: {
  sessionId: string;
  workspace: unknown;
  projectPath: string;
  projectLabel: string;
  projects: DesktopProjectSummary[];
  onMoveSessionToProject?: (sessionId: string, projectPath: string) => Promise<void>;
  onAddProject?: (onAdded?: (projectPath: string) => void) => void;
}) {
  const groups = useMemo(() => groupProjectSessions(projects, []), [projects]);
  const { pending, failed } = sessionProjectMove(workspace);
  if (!onMoveSessionToProject) {
    return (
      <div className="session-rail-row" title={t('Project')}>
        <Folder size={14} className="session-rail-ic" aria-hidden="true" />
        <span className="sr-only">{t('Project')}</span>
        <span className="session-rail-cut">{projectLabel || t('No project')}</span>
      </div>
    );
  }
  const nameOf = (path: string | null) =>
    path ? (groups.find((group) => group.key === projectIdentity(path))?.name ?? path) : t('No project');
  const move = (path: string) => {
    void onMoveSessionToProject(sessionId, path).catch((reason: unknown) => showLocalizedErrorToast(reason));
  };
  return (
    <>
      <div className="session-rail-project">
        <RailProjectSelect
          projects={projects}
          projectPath={projectPath}
          projectLabel={projectLabel}
          trailing={
            pending && (
              <span className="session-rail-num session-rail-cut" data-pending="true">
                {t('Moving to {{project}} after this turn', { project: nameOf(pending.projectPath) })}
              </span>
            )
          }
          onClear={() => move('')}
          onSelect={move}
          onAddProject={onAddProject}
        />
        {pending && (
          <button
            type="button"
            className="session-rail-icon"
            aria-label={t('Cancel move')}
            title={t('Cancel move')}
            // The session's own project again ('' for a task session) drops the pending move.
            onClick={() => move(projectPath)}
          >
            <X size={14} aria-hidden="true" />
          </button>
        )}
      </div>
      {failed && !pending && (
        <p className="session-rail-note" data-tone="warning" role="status">
          {failed.message}
        </p>
      )}
    </>
  );
}

/** A Workflow or Delegation row: the route label's own choices, under the row. */
function ChoiceRow({ choice }: { choice: RouteSessionChoice }) {
  const row = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const Icon = choice.id === 'orchestration-mode' ? Users : Workflow;
  return (
    <>
      <button
        ref={row}
        type="button"
        className="session-rail-row session-rail-pick"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-disabled={choice.disabled || undefined}
        title={choice.label}
        onKeyDown={(event) => openOnArrow(event, open, () => !choice.disabled && setOpen(true))}
        onClick={() => {
          if (!choice.disabled) setOpen(!open);
        }}
      >
        <Icon size={14} className="session-rail-ic" aria-hidden="true" />
        <span className="sr-only">{choice.label}</span>
        <span className="session-rail-cut">{choice.valueLabel}</span>
        <RailPickMark />
      </button>
      {open && (
        <ComposerRouteChoices
          anchor={row}
          choices={[choice]}
          side="below"
          align="start"
          width="anchor"
          onClose={(restoreFocus) => {
            setOpen(false);
            if (restoreFocus) row.current?.focus({ preventScroll: true });
          }}
        />
      )}
    </>
  );
}

/** The Model row: the composer's model pill, its sheet opening under the row. */
function RailModelRow({
  model,
  agentMode,
  answersModelPickerRequests,
}: {
  model: RailModelProps;
  agentMode: boolean;
  answersModelPickerRequests: boolean;
}) {
  const routeApplied = useAgentChatRouteApplied(model.onRoutePreferenceApplied, model.sessionId, agentMode);
  return (
    <div className="session-rail-model">
      <ModelSelector
        {...model}
        onRoutePreferenceApplied={routeApplied}
        answersModelPickerRequests={answersModelPickerRequests}
        sheetAlign="start"
        sheetPlacement="below"
        triggerRowLabel={t('Model')}
      />
      <ServerAccountBadge />
    </div>
  );
}

/** What a New Task draft's composer offers beside the model, for its panel. */
export type DraftRailInfo = {
  draftId: string;
  /** The context bar's project, branch, workflow and delegation (absent in agent mode, as under the composer). */
  contextControls: boolean;
  projectDisabled: boolean;
  routeDisabled: boolean;
  workflow: DesktopWorkflowState | null;
  orchestrationMode: DesktopOrchestrationMode | null;
  onClearProject(): void;
  onSelectProject(path: string): void;
  onWorkflow?(workflow: DesktopWorkflowState): void;
  onOrchestrationMode?(mode: DesktopOrchestrationMode): void;
};

/** A New Task draft's Info: what its composer offers (project, branch, model,
 *  workflow and delegation), each row changing the draft's own. */
export function DraftInfoSection({
  open,
  onToggle,
  draft,
  projectPath,
  projectLabel,
  projects,
  answersModelPickerRequests,
  model,
  onAddProject,
}: {
  open: boolean;
  onToggle(): void;
  draft: DraftRailInfo;
  projectPath: string;
  projectLabel: string;
  projects: DesktopProjectSummary[];
  answersModelPickerRequests: boolean;
  model: RailModelProps;
  onAddProject?: (onAdded?: (projectPath: string) => void) => void;
}) {
  const choices = useDraftRouteChoices({
    workflow: draft.workflow,
    mode: draft.orchestrationMode,
    disabled: draft.routeDisabled,
    onWorkflow: draft.onWorkflow,
    onMode: draft.onOrchestrationMode,
  });
  return (
    <RailSection
      category="info"
      title={t('Info')}
      open={open}
      onToggle={onToggle}
      summary={<span className="session-rail-cut">{projectLabel || t('No project')}</span>}
    >
      {draft.contextControls && (
        <>
          <RailProjectSelect
            projectPath={projectPath}
            projectLabel={projectLabel}
            projects={projects}
            disabled={draft.projectDisabled}
            onClear={draft.onClearProject}
            onSelect={draft.onSelectProject}
            onAddProject={onAddProject}
          />
          <BranchChip
            sessionId=""
            draftId={draft.draftId}
            projectPath={projectPath}
            disabled={draft.routeDisabled}
            renderTrigger={(button, view) => (
              <button
                {...button}
                type="button"
                className="session-rail-row session-rail-pick"
                title={t('Branch and worktree')}
                onKeyDown={(event) => openOnArrow(event, button['aria-expanded'], view.open)}
              >
                <GitBranch size={14} className="session-rail-ic" aria-hidden="true" />
                <span className="sr-only">{t('Branch')}</span>
                <span className="session-rail-cut">{view.label}</span>
                <RailPickMark />
              </button>
            )}
          />
        </>
      )}
      <RailModelRow model={model} agentMode={false} answersModelPickerRequests={answersModelPickerRequests} />
      {draft.contextControls && choices.map((choice) => <ChoiceRow key={choice.id} choice={choice} />)}
    </RailSection>
  );
}

export function InfoSection({
  open,
  onToggle,
  snapshot,
  sessionId,
  workspace,
  projectPath,
  projectLabel,
  projects,
  locked,
  agentMode,
  answersModelPickerRequests,
  model,
  sessionChoices,
  onViewChanges,
  onFlash,
  onMoveSessionToProject,
  onAddProject,
  onOpenCommandSurface,
}: {
  open: boolean;
  onToggle(): void;
  /** The lane's header view: context and usage. */
  snapshot: Snapshot;
  sessionId: string;
  workspace: DesktopSessionWorkspace | null;
  projectPath: string;
  projectLabel: string;
  projects: DesktopProjectSummary[];
  locked: boolean;
  agentMode: boolean;
  /** The panel answers requestOpenModelPicker (the composer's pill is gone while it shows). */
  answersModelPickerRequests: boolean;
  model: RailModelProps;
  sessionChoices: RouteSessionChoice[];
  onViewChanges?: () => void;
  onFlash(flash: ComposerIslandFlash): void;
  onMoveSessionToProject?: (sessionId: string, projectPath: string) => Promise<void>;
  onAddProject?: (onAdded?: (projectPath: string) => void) => void;
  onOpenCommandSurface(surface: 'context' | 'stats'): void;
}) {
  // What the composer's footer shows for this kind of session: a bot's home
  // thread and a group room read their routines instead of coding usage, and
  // a room's members each run their own model (no model, no context).
  const routines = Boolean(agentIdOfHomeSession(sessionId) || roomIdOfSession(sessionId));
  const room = Boolean(roomIdOfSession(sessionId));
  return (
    <RailSection
      category="info"
      title={t('Info')}
      open={open}
      onToggle={onToggle}
      summary={<span className="session-rail-cut">{projectLabel || t('No project')}</span>}
    >
      <ProjectRow
        sessionId={sessionId}
        workspace={workspace}
        projectPath={projectPath}
        projectLabel={projectLabel}
        projects={projects}
        onMoveSessionToProject={onMoveSessionToProject}
        onAddProject={onAddProject}
      />
      {!agentMode && (
        <BranchIslandSegment
          sessionId={sessionId}
          workspace={workspace}
          projectPath={projectPath}
          locked={locked}
          onViewChanges={onViewChanges}
          onFlash={onFlash}
          renderTrigger={(button, view) => (
            <button
              {...button}
              type="button"
              className="session-rail-row session-rail-pick"
              onKeyDown={(event) => openOnArrow(event, button['aria-expanded'], button.onClick)}
            >
              <GitBranch size={14} className="session-rail-ic" aria-hidden="true" />
              <span className="sr-only">{t('Branch')}</span>
              <span className="session-rail-cut">{view.branch}</span>
              <RailPickMark />
            </button>
          )}
        />
      )}
      {!room && (
        <RailModelRow model={model} agentMode={agentMode} answersModelPickerRequests={answersModelPickerRequests} />
      )}
      {sessionChoices.map((choice) => (
        <ChoiceRow key={choice.id} choice={choice} />
      ))}
      {routines ? (
        <div className="session-rail-row session-rail-usage" title={t('Routines')}>
          <CalendarClock size={14} className="session-rail-ic" aria-hidden="true" />
          <span className="sr-only">{t('Routines')}</span>
          <ComposerRoutineReadout sessionId={sessionId} hidden={!open} />
        </div>
      ) : (
        <RailUsageRow snapshot={snapshot} sessionId={sessionId} onOpen={() => onOpenCommandSurface('stats')} />
      )}
    </RailSection>
  );
}

const sameLiveRate = (left: Snapshot, right: Snapshot) =>
  liveTokensPerSecond(left.spinner) === liveTokensPerSecond(right.spinner);

/** Info's Usage row: the session's totals from the panel's snapshot, and the streaming call's live rate, which only
 *  this row hears (the rest of the panel reads no spinner). */
function RailUsageRow({ snapshot, sessionId, onOpen }: { snapshot: Snapshot; sessionId: string; onOpen(): void }) {
  const lane = useSessionLane(sessionId, defaultSessionLaneStore, sameLiveRate, Boolean(sessionId));
  const usage = usageWithCostVariants(lane ? { ...snapshot, spinner: lane.spinner } : snapshot);
  // A session that has not run yet has no usage to read.
  if (!usage.some((items) => items.length > 0)) return null;
  return (
    <button type="button" className="session-rail-row session-rail-usage" title={t('Open usage')} onClick={onOpen}>
      <Activity size={14} className="session-rail-ic" aria-hidden="true" />
      <span className="sr-only">{t('Usage')}</span>
      <FittedReadout variants={usage} title={t('Session usage')} gap={4} />
    </button>
  );
}

type ContextMeasurementSource = 'last_api_request' | 'pending' | 'unavailable';

type ContextMeasurementTarget = {
  reading: number | null;
  source: ContextMeasurementSource;
  updatedAt: number | null;
  routeKey: string;
  compactEpoch: number | null;
};

type ContextStatusOptions = {
  source?: ContextMeasurementSource;
  updatedAt?: number | null;
  routeKey?: string;
  compactEpoch?: number | null;
  owner?: object;
};

type DrawableContextMeta = {
  reading: number | null;
  routeKey: string;
  statusRouteKey: string;
  compactEpoch: number | null;
  statusCompactEpoch: number | null;
};

type RetainedContextStatus = DrawableContextMeta & {
  sessionId: string;
  value: unknown;
  updatedAt: number | null;
};

type CachedContextStatus = {
  value: unknown;
  reading: number | null;
  source: ContextMeasurementSource;
  updatedAt: number | null;
  routeKey: string;
  statusRouteKey: string;
  compactEpoch: number | null;
  statusCompactEpoch: number | null;
  prefetched?: boolean;
  prefetchGen?: number;
  dispatchedReading?: number | null;
};

type PrefetchOutcome = {
  ok: boolean;
  value: unknown;
};

type PrefetchSettleReason = 'settled' | 'cancelled';

type SettledPrefetchPayload = {
  value: unknown;
  reading: number | null;
  source: ContextMeasurementSource;
  updatedAt: number | null;
  statusRouteKey: string;
  statusCompactEpoch: number | null;
};

type DispatchedTargetMeta = {
  reading?: number | null;
  source?: ContextMeasurementSource;
  updatedAt?: number | null;
  routeKey?: string;
  compactEpoch: number | null;
};

type PrefetchEntry = {
  sessionId: string;
  gen: number;
  dispatchedReading: number | null | undefined;
  dispatchedSource: ContextMeasurementSource | undefined;
  dispatchedUpdatedAt: number | null | undefined;
  dispatchedRouteKey: string;
  compactEpoch: number | null;
  request: Promise<PrefetchOutcome>;
  settled: SettledPrefetchPayload | null;
  ownerRefs: Map<object, number>;
  consumedCount: number;
  adopted: boolean;
  cancelled: boolean;
  waiters: Set<(reason: PrefetchSettleReason) => void>;
};

/** The last context status read of each session, tied to the reading, route,
 *  and compaction epoch it describes: another mount takes it directly for a
 *  matching measurement, or keeps compatible proportions drawn while a newer
 *  reading's status is in flight. */
const contextStatuses = new RendererLruCache<string, CachedContextStatus>({
  name: 'session-rail-context',
  maxEntries: 64,
  maxChars: 256 * 1024,
  measure: (entry, key) => key.length + JSON.stringify(entry.value ?? null).length,
});

const contextStatusInFlight = new Map<string, PrefetchEntry>();
const contextStatusPrefetched = new Map<string, PrefetchEntry>();
const contextStatusLatestGen = new Map<string, number>();
const observedCompactEpochs = new Map<string, number>();
let contextStatusGenSeq = 0;
const contextPartCounts = new Map<string, number>();

function recordObservedCompactEpoch(sessionId: string, epoch: number | null): void {
  if (!sessionId || epoch === null) return;
  const previous = observedCompactEpochs.get(sessionId);
  if (previous !== undefined && previous >= epoch) return;
  observedCompactEpochs.delete(sessionId);
  observedCompactEpochs.set(sessionId, epoch);
  if (observedCompactEpochs.size > 128) {
    const oldest = observedCompactEpochs.keys().next().value;
    if (oldest !== undefined) observedCompactEpochs.delete(oldest);
  }
}

function effectiveCompactEpoch(sessionId: string, catalogEpoch: number | null): number | null {
  const observed = sessionId ? (observedCompactEpochs.get(sessionId) ?? null) : null;
  if (catalogEpoch === null) return observed;
  if (observed === null) return catalogEpoch;
  return Math.max(catalogEpoch, observed);
}

function positiveFiniteOrNull(value: unknown): number | null {
  const num = Number(value);
  return Number.isFinite(num) && num > 0 ? num : null;
}

export function contextRouteKey(provider: unknown, model: unknown): string {
  const p = typeof provider === 'string' ? provider.trim() : '';
  const m = typeof model === 'string' ? model.trim() : '';
  return p || m ? `${p}\0${m}` : '';
}

function statusRouteKey(status: unknown): string {
  if (!status || typeof status !== 'object') return '';
  const record = status as Record<string, unknown>;
  return contextRouteKey(record.provider, record.model);
}

function statusCompactCount(status: unknown): number | null {
  if (!status || typeof status !== 'object') return null;
  const compaction = (status as Record<string, unknown>).compaction;
  if (!compaction || typeof compaction !== 'object') return null;
  const count = (compaction as Record<string, unknown>).compactCount;
  return typeof count === 'number' && Number.isSafeInteger(count) && count >= 0 ? count : null;
}

function statusMeasurementInfo(status: unknown): {
  reading: number | null | undefined;
  source: ContextMeasurementSource | undefined;
  updatedAt: number | null | undefined;
} {
  if (!status || typeof status !== 'object') {
    return { reading: undefined, source: undefined, updatedAt: undefined };
  }
  const record = status as Record<string, unknown>;
  const measurement =
    record.measurement && typeof record.measurement === 'object'
      ? (record.measurement as Record<string, unknown>)
      : null;
  if (measurement) {
    const rawSource = typeof measurement.source === 'string' ? measurement.source : '';
    const source: ContextMeasurementSource | undefined =
      rawSource === 'last_api_request' || rawSource === 'pending' || rawSource === 'unavailable'
        ? rawSource
        : undefined;
    const tokens = positiveFiniteOrNull(measurement.tokens);
    const updatedAt = positiveFiniteOrNull(measurement.updatedAt);
    return {
      reading: source === 'last_api_request' ? tokens : source ? null : undefined,
      source,
      updatedAt: measurement.updatedAt === null ? null : updatedAt,
    };
  }
  const usedSource = typeof record.usedSource === 'string' ? record.usedSource : '';
  if (usedSource === 'last_api_request') {
    return { reading: positiveFiniteOrNull(record.usedTokens), source: 'last_api_request', updatedAt: undefined };
  }
  if (usedSource === 'post_compact') {
    return { reading: null, source: 'pending', updatedAt: undefined };
  }
  return { reading: undefined, source: undefined, updatedAt: undefined };
}

function isBehindCompactEpoch(
  statusEpoch: number | null,
  requestedEpoch: number | null,
  targetEpoch: number | null
): boolean {
  if (targetEpoch === null) return false;
  if (statusEpoch !== null) return statusEpoch < targetEpoch;
  if (requestedEpoch !== null) return requestedEpoch < targetEpoch;
  return targetEpoch > 0;
}

function routesCompatible(recordedStatusRoute: string, recordedRequestedRoute: string, targetRoute: string): boolean {
  if (!targetRoute) return true;
  const effective = recordedStatusRoute || recordedRequestedRoute;
  return !effective || effective === targetRoute;
}

function statusMatchesTarget(
  sessionId: string,
  status: unknown,
  dispatched: DispatchedTargetMeta,
  target: ContextMeasurementTarget
): boolean {
  if (dispatched.reading !== undefined && dispatched.reading !== target.reading) return false;
  if (dispatched.source !== undefined && dispatched.source !== target.source) return false;
  if (
    dispatched.updatedAt !== undefined &&
    dispatched.updatedAt !== null &&
    target.updatedAt !== null &&
    dispatched.updatedAt !== target.updatedAt
  ) {
    return false;
  }
  const statusCompact = statusCompactCount(status);
  if (isBehindCompactEpoch(statusCompact, dispatched.compactEpoch, target.compactEpoch)) return false;
  if (!routesCompatible(statusRouteKey(status), dispatched.routeKey ?? '', target.routeKey)) return false;
  if (status && typeof status === 'object') {
    const record = status as Record<string, unknown>;
    if (typeof record.sessionId === 'string' && record.sessionId && record.sessionId !== sessionId) return false;
    const measurement =
      record.measurement && typeof record.measurement === 'object'
        ? (record.measurement as Record<string, unknown>)
        : null;
    if (measurement) {
      const mSource = typeof measurement.source === 'string' ? measurement.source : '';
      const mTokens = positiveFiniteOrNull(measurement.tokens);
      const mUpdatedAt = positiveFiniteOrNull(measurement.updatedAt);
      if (target.reading === null) {
        if (mSource === 'last_api_request') return false;
        if (mSource && mSource !== target.source) return false;
        if (target.updatedAt !== null && mUpdatedAt !== null && mUpdatedAt !== target.updatedAt) return false;
      } else {
        if (mSource === 'pending' || mSource === 'unavailable') return false;
        if (mSource === 'last_api_request' && mTokens !== null && mTokens !== target.reading) return false;
        if (target.updatedAt !== null && mUpdatedAt !== null && mUpdatedAt !== target.updatedAt) return false;
      }
    }
    const statusSource = typeof record.usedSource === 'string' ? record.usedSource : '';
    const statusTokens = positiveFiniteOrNull(record.usedTokens);
    if (target.reading === null) {
      if (statusSource === 'last_api_request') return false;
    } else if (statusSource === 'post_compact') {
      return false;
    } else if (statusSource === 'last_api_request' && statusTokens !== null && statusTokens !== target.reading) {
      return false;
    }
  }
  return true;
}

function prefetchDispatchedMeta(entry: PrefetchEntry): DispatchedTargetMeta {
  return {
    reading: entry.dispatchedReading,
    source: entry.dispatchedSource,
    updatedAt: entry.dispatchedUpdatedAt,
    routeKey: entry.dispatchedRouteKey,
    compactEpoch: entry.compactEpoch,
  };
}

function statusCompatibleAsFallback(
  sessionId: string,
  status: unknown,
  meta: DrawableContextMeta,
  target: ContextMeasurementTarget
): boolean {
  if (status === null || status === undefined) return false;
  if (target.reading === null) {
    // Crossing from a numeric reading into null (compaction / route reset) never reuses
    // pre-compaction proportions; refreshing within an existing null-reading regime
    // (e.g. an unavailable-usage provider whose updatedAt advances) stays drawn.
    if (meta.reading !== null) return false;
    const info = statusMeasurementInfo(status);
    if (info.source === 'last_api_request') return false;
  }
  if (typeof status === 'object') {
    const record = status as Record<string, unknown>;
    if (typeof record.sessionId === 'string' && record.sessionId && record.sessionId !== sessionId) return false;
  }
  if (!routesCompatible(meta.statusRouteKey, meta.routeKey, target.routeKey)) return false;
  if (isBehindCompactEpoch(meta.statusCompactEpoch, meta.compactEpoch, target.compactEpoch)) return false;
  return true;
}

function cachedMatchesExact(cached: CachedContextStatus, target: ContextMeasurementTarget): boolean {
  return (
    !cached.prefetched &&
    cached.reading === target.reading &&
    cached.source === target.source &&
    cached.updatedAt === target.updatedAt &&
    routesCompatible(cached.statusRouteKey, cached.routeKey, target.routeKey) &&
    !isBehindCompactEpoch(cached.statusCompactEpoch, cached.compactEpoch, target.compactEpoch)
  );
}

function drainPrefetchWaiters(entry: PrefetchEntry, reason: PrefetchSettleReason): void {
  if (entry.waiters.size === 0) return;
  const waiters = [...entry.waiters];
  entry.waiters.clear();
  for (const notify of waiters) notify(reason);
}

function cancelPrefetchEntry(entry: PrefetchEntry): void {
  if (entry.cancelled) return;
  entry.cancelled = true;
  if (contextStatusInFlight.get(entry.sessionId) === entry) {
    contextStatusInFlight.delete(entry.sessionId);
  }
  if (contextStatusPrefetched.get(entry.sessionId) === entry) {
    contextStatusPrefetched.delete(entry.sessionId);
    const cached = contextStatuses.peek(entry.sessionId);
    if (cached?.prefetched && cached.prefetchGen === entry.gen) contextStatuses.delete(entry.sessionId);
  }
  drainPrefetchWaiters(entry, 'cancelled');
}

onSessionCompactEpochAdvance((sessionId, epoch) => {
  recordObservedCompactEpoch(sessionId, epoch);
  const cached = contextStatuses.peek(sessionId);
  if (cached && isBehindCompactEpoch(cached.statusCompactEpoch, cached.compactEpoch, epoch)) {
    contextStatuses.delete(sessionId);
  }
  const prefetched = contextStatusPrefetched.get(sessionId);
  if (
    prefetched &&
    isBehindCompactEpoch(prefetched.settled?.statusCompactEpoch ?? null, prefetched.compactEpoch, epoch)
  ) {
    cancelPrefetchEntry(prefetched);
  }
  const inflight = contextStatusInFlight.get(sessionId);
  if (inflight && !inflight.adopted && isBehindCompactEpoch(null, inflight.compactEpoch, epoch)) {
    cancelPrefetchEntry(inflight);
  }
});

function leasePrefetchEntry(entry: PrefetchEntry, owner?: object): () => void {
  const token = owner ?? {};
  entry.ownerRefs.set(token, (entry.ownerRefs.get(token) ?? 0) + 1);
  let released = false;
  return () => {
    if (released) return;
    released = true;
    const remaining = (entry.ownerRefs.get(token) ?? 0) - 1;
    if (remaining > 0) {
      entry.ownerRefs.set(token, remaining);
      return;
    }
    entry.ownerRefs.delete(token);
    if (entry.ownerRefs.size > 0) return;
    if (entry.adopted) {
      if (contextStatusPrefetched.get(entry.sessionId) === entry) {
        contextStatusPrefetched.delete(entry.sessionId);
      }
      return;
    }
    cancelPrefetchEntry(entry);
  };
}

/** Whether ContextSection can draw `sessionId` at `reading` right now without waiting for a fresh fetch. */
export function hasDrawableContextStatus(
  sessionId: string,
  reading?: number | null,
  options?: ContextStatusOptions
): boolean {
  if (!sessionId) return false;
  const catalogEpoch = options?.compactEpoch !== undefined ? options.compactEpoch : sessionCompactEpoch(sessionId);
  const compactEpoch = effectiveCompactEpoch(sessionId, catalogEpoch);
  const routeKey = options?.routeKey ?? '';
  const target: ContextMeasurementTarget | null =
    reading !== undefined
      ? {
          reading,
          source: options?.source ?? (reading === null ? 'pending' : 'last_api_request'),
          updatedAt: options?.updatedAt ?? null,
          routeKey,
          compactEpoch,
        }
      : null;
  const prefetchedEntry = contextStatusPrefetched.get(sessionId);
  if (prefetchedEntry && !prefetchedEntry.cancelled && prefetchedEntry.settled) {
    const settled = prefetchedEntry.settled;
    if (
      !isBehindCompactEpoch(settled.statusCompactEpoch, prefetchedEntry.compactEpoch, compactEpoch) &&
      routesCompatible(settled.statusRouteKey, prefetchedEntry.dispatchedRouteKey, routeKey)
    ) {
      if (target === null) return true;
      if (statusMatchesTarget(sessionId, settled.value, prefetchDispatchedMeta(prefetchedEntry), target)) {
        return true;
      }
    }
  }
  const cached = contextStatuses.peek(sessionId);
  if (cached === undefined || cached.prefetched) return false;
  if (isBehindCompactEpoch(cached.statusCompactEpoch, cached.compactEpoch, compactEpoch)) return false;
  if (!routesCompatible(cached.statusRouteKey, cached.routeKey, routeKey)) return false;
  if (target === null) return true;
  if (cachedMatchesExact(cached, target)) return true;
  if (cached.reading === reading && reading === null && cached.value === null && cached.source === target.source) {
    return true;
  }
  return statusCompatibleAsFallback(sessionId, cached.value, cached, target);
}

/** True once no active entry prefetch is still in flight for `sessionId`. */
export function isContextStatusPrefetchSettled(sessionId: string): boolean {
  if (!sessionId) return true;
  const entry = contextStatusInFlight.get(sessionId);
  return !entry || entry.cancelled;
}

/** Invokes `onSettled` once the active entry prefetch for `sessionId` settles or is cancelled. */
export function onContextStatusPrefetchSettled(
  sessionId: string,
  onSettled: (reason: PrefetchSettleReason) => void
): () => void {
  const entry = sessionId ? contextStatusInFlight.get(sessionId) : undefined;
  if (!entry || entry.cancelled) return () => {};
  entry.waiters.add(onSettled);
  return () => {
    entry.waiters.delete(onSettled);
  };
}

function nextContextStatusGen(sessionId: string): number {
  const next = ++contextStatusGenSeq;
  contextStatusLatestGen.delete(sessionId);
  contextStatusLatestGen.set(sessionId, next);
  if (contextStatusLatestGen.size > 128) {
    const oldest = contextStatusLatestGen.keys().next().value;
    if (oldest !== undefined) contextStatusLatestGen.delete(oldest);
  }
  return next;
}

function rememberContextPartCount(sessionId: string, count: number): void {
  if (count <= 0 || !sessionId) return;
  contextPartCounts.delete(sessionId);
  contextPartCounts.set(sessionId, count);
  if (contextPartCounts.size > 64) {
    const oldest = contextPartCounts.keys().next().value;
    if (oldest !== undefined) contextPartCounts.delete(oldest);
  }
}

/** Warms the session's context breakdown in parallel with session read.
 *  Returns a lease cleanup that discards an unconsumed prefetch only once every
 *  pane leasing it has left before ContextSection mounts. */
export function prefetchContextStatus(
  sessionId: string,
  reading?: number | null,
  options?: ContextStatusOptions
): () => void {
  if (!sessionId) return () => {};
  // Entering a null reading (compaction or route reset) fences out any prior non-prefetched
  // numeric breakdown immediately so a numeric reading arriving mid-wait before ContextSection
  // mounts cannot resurrect pre-compaction proportions.
  if (reading === null) {
    const existing = contextStatuses.peek(sessionId);
    if (existing && !existing.prefetched && existing.reading !== null) {
      contextStatuses.delete(sessionId);
    }
  }
  const catalogEpoch = options?.compactEpoch !== undefined ? options.compactEpoch : sessionCompactEpoch(sessionId);
  const compactEpoch = effectiveCompactEpoch(sessionId, catalogEpoch);
  const routeKey = options?.routeKey ?? '';
  const existingInFlight = contextStatusInFlight.get(sessionId);
  if (
    existingInFlight &&
    !existingInFlight.cancelled &&
    !isBehindCompactEpoch(null, existingInFlight.compactEpoch, compactEpoch) &&
    (reading === undefined ||
      existingInFlight.dispatchedReading === undefined ||
      existingInFlight.dispatchedReading === reading) &&
    (options?.source === undefined ||
      existingInFlight.dispatchedSource === undefined ||
      existingInFlight.dispatchedSource === options.source) &&
    (options?.updatedAt === undefined ||
      options.updatedAt === null ||
      existingInFlight.dispatchedUpdatedAt === undefined ||
      existingInFlight.dispatchedUpdatedAt === null ||
      existingInFlight.dispatchedUpdatedAt === options.updatedAt) &&
    (!routeKey || !existingInFlight.dispatchedRouteKey || existingInFlight.dispatchedRouteKey === routeKey)
  ) {
    return leasePrefetchEntry(existingInFlight, options?.owner);
  }
  const existingPrefetched = contextStatusPrefetched.get(sessionId);
  if (existingPrefetched && hasDrawableContextStatus(sessionId, reading, options)) {
    return leasePrefetchEntry(existingPrefetched, options?.owner);
  }
  if (hasDrawableContextStatus(sessionId, reading, options)) {
    return () => {};
  }
  const invoke = window.mixdogDesktop?.invokeCapability;
  if (typeof invoke !== 'function') return () => {};
  if (existingInFlight && !existingInFlight.adopted && existingInFlight.ownerRefs.size === 0) {
    cancelPrefetchEntry(existingInFlight);
  }
  const gen = nextContextStatusGen(sessionId);
  const entry: PrefetchEntry = {
    sessionId,
    gen,
    dispatchedReading: reading,
    dispatchedSource: options?.source,
    dispatchedUpdatedAt: options?.updatedAt,
    dispatchedRouteKey: routeKey,
    compactEpoch,
    request: Promise.resolve({ ok: false, value: null }),
    settled: null,
    ownerRefs: new Map(),
    consumedCount: 0,
    adopted: false,
    cancelled: false,
    waiters: new Set(),
  };
  entry.request = Promise.resolve(invoke({ capability: 'contextStatus', sessionId }))
    .then(
      (result): PrefetchOutcome => ({ ok: true, value: result?.value ?? null }),
      (): PrefetchOutcome => ({ ok: false, value: null })
    )
    .then((outcome) => {
      if (outcome.ok && contextStatusLatestGen.get(sessionId) === gen && !entry.cancelled && !entry.adopted) {
        const statusCompact = statusCompactCount(outcome.value);
        const liveEpoch = effectiveCompactEpoch(sessionId, sessionCompactEpoch(sessionId));
        if (!isBehindCompactEpoch(statusCompact, entry.compactEpoch, liveEpoch)) {
          recordObservedCompactEpoch(sessionId, statusCompact);
          const info = statusMeasurementInfo(outcome.value);
          const sRoute = statusRouteKey(outcome.value);
          const settledReading = info.reading !== undefined ? info.reading : (reading ?? null);
          const settledSource = info.source ?? options?.source ?? 'pending';
          const settledUpdatedAt = info.updatedAt !== undefined ? info.updatedAt : (options?.updatedAt ?? null);
          entry.settled = {
            value: outcome.value,
            reading: settledReading,
            source: settledSource,
            updatedAt: settledUpdatedAt,
            statusRouteKey: sRoute,
            statusCompactEpoch: statusCompact,
          };
          contextStatuses.set(sessionId, {
            value: outcome.value,
            reading: settledReading,
            source: settledSource,
            updatedAt: settledUpdatedAt,
            routeKey,
            statusRouteKey: sRoute,
            compactEpoch: entry.compactEpoch,
            statusCompactEpoch: statusCompact,
            prefetched: true,
            prefetchGen: gen,
            dispatchedReading: reading,
          });
          contextStatusPrefetched.delete(sessionId);
          contextStatusPrefetched.set(sessionId, entry);
          if (contextStatusPrefetched.size > 64) {
            const oldest = contextStatusPrefetched.keys().next().value;
            if (oldest !== undefined) {
              const evicted = contextStatusPrefetched.get(oldest);
              if (evicted) cancelPrefetchEntry(evicted);
            }
          }
        }
      }
      return outcome;
    })
    .finally(() => {
      if (contextStatusInFlight.get(sessionId) === entry) {
        contextStatusInFlight.delete(sessionId);
      }
      drainPrefetchWaiters(entry, entry.cancelled ? 'cancelled' : 'settled');
    });
  contextStatusInFlight.set(sessionId, entry);
  return leasePrefetchEntry(entry, options?.owner);
}

/** The session's context status (what its window holds, by kind), read while
 *  the category is open or its head has no reading to show: for the session
 *  shown and again for each measurement, route, or compaction boundary, so the
 *  rows describe the window the head measures. */
function useContextStatus(
  sessionId: string,
  open: boolean,
  reading: number | null,
  shown = true,
  source: ContextMeasurementSource = reading === null ? 'pending' : 'last_api_request',
  updatedAt: number | null = null,
  routeKey = ''
): { status: unknown; loading: boolean } {
  const catalogEpoch = useSessionCompactEpoch(sessionId);
  const compactEpoch = effectiveCompactEpoch(sessionId, catalogEpoch);
  const target: ContextMeasurementTarget = { reading, source, updatedAt, routeKey, compactEpoch };
  const [state, setState] = useState<{
    read: {
      sessionId: string;
      reading: number | null;
      source: ContextMeasurementSource;
      updatedAt: number | null;
      routeKey: string;
      compactEpoch: number | null;
      statusCompactEpoch: number | null;
      status: unknown;
      settled: boolean;
    } | null;
    retained: RetainedContextStatus | null;
  }>({ read: null, retained: null });
  const lastEffectRef = useRef<{
    sessionId: string;
    open: boolean;
    shown: boolean;
    reading: number | null;
    source: ContextMeasurementSource;
    updatedAt: number | null;
    routeKey: string;
    catalogEpoch: number | null;
  } | null>(null);
  useEffect(() => {
    if (!sessionId || !shown) return undefined;
    const prev = lastEffectRef.current;
    const initialForSession = prev?.sessionId !== sessionId;
    const onlyCompactEpochChanged =
      !initialForSession &&
      prev?.open === open &&
      prev?.shown === shown &&
      prev?.reading === reading &&
      prev?.source === source &&
      prev?.updatedAt === updatedAt &&
      prev?.routeKey === routeKey &&
      prev?.catalogEpoch !== catalogEpoch;
    const crossedNumericToNull =
      reading === null && prev !== null && !initialForSession && prev.reading !== null;
    lastEffectRef.current = { sessionId, open, shown, reading, source, updatedAt, routeKey, catalogEpoch };
    if (!open) {
      const pendingPrefetch = contextStatusInFlight.get(sessionId);
      if (pendingPrefetch && !pendingPrefetch.adopted && pendingPrefetch.ownerRefs.size === 0) {
        cancelPrefetchEntry(pendingPrefetch);
      }
      const unconsumedPrefetch = contextStatusPrefetched.get(sessionId);
      if (unconsumedPrefetch && unconsumedPrefetch.ownerRefs.size === 0) {
        cancelPrefetchEntry(unconsumedPrefetch);
      }
      return undefined;
    }
    const effectEpoch = effectiveCompactEpoch(sessionId, catalogEpoch);
    const targetSnapshot: ContextMeasurementTarget = {
      reading,
      source,
      updatedAt,
      routeKey,
      compactEpoch: effectEpoch,
    };
    if (onlyCompactEpochChanged) {
      const existing = contextStatuses.peek(sessionId);
      if (existing && cachedMatchesExact(existing, targetSnapshot)) {
        setState({
          read: {
            sessionId,
            reading,
            source,
            updatedAt,
            routeKey,
            compactEpoch: effectEpoch,
            statusCompactEpoch: existing.statusCompactEpoch,
            status: existing.value,
            settled: true,
          },
          retained:
            existing.value !== null
              ? {
                  sessionId,
                  value: existing.value,
                  reading,
                  updatedAt,
                  routeKey,
                  statusRouteKey: existing.statusRouteKey,
                  compactEpoch: effectEpoch,
                  statusCompactEpoch: existing.statusCompactEpoch,
                }
              : null,
        });
        return undefined;
      }
    }
    // Crossing from a numeric reading into null (compaction or route reset) fences out any prior
    // breakdown (including an earlier post-compaction estimate from before the numeric turn) so
    // stale proportions cannot resurrect. Null-to-null refreshes (e.g. unavailable usage) stay intact.
    if (reading === null) {
      const existing = contextStatuses.peek(sessionId);
      if (existing && !existing.prefetched && (crossedNumericToNull || existing.reading !== null)) {
        contextStatuses.delete(sessionId);
      }
      setState((currentState) => {
        const dropRead =
          currentState.read?.sessionId === sessionId && (crossedNumericToNull || currentState.read.reading !== null);
        const dropRetained =
          currentState.retained?.sessionId === sessionId &&
          (crossedNumericToNull || currentState.retained.reading !== null);
        if (!dropRead && !dropRetained) return currentState;
        return {
          read: dropRead ? null : currentState.read,
          retained: dropRetained ? null : currentState.retained,
        };
      });
    }
    const prefetchedEntry = initialForSession ? contextStatusPrefetched.get(sessionId) : undefined;
    if (prefetchedEntry) {
      const prefetched = prefetchedEntry.settled;
      if (prefetched !== null) {
        if (
          statusMatchesTarget(
            sessionId,
            prefetched.value,
            prefetchDispatchedMeta(prefetchedEntry),
            targetSnapshot
          )
        ) {
          prefetchedEntry.adopted = true;
          prefetchedEntry.consumedCount += 1;
          if (prefetchedEntry.consumedCount >= Math.max(1, prefetchedEntry.ownerRefs.size)) {
            contextStatusPrefetched.delete(sessionId);
          }
          const sRoute = prefetched.statusRouteKey;
          const sCompact = prefetched.statusCompactEpoch;
          recordObservedCompactEpoch(sessionId, sCompact);
          contextStatuses.set(sessionId, {
            value: prefetched.value,
            reading,
            source,
            updatedAt,
            routeKey,
            statusRouteKey: sRoute,
            compactEpoch: effectEpoch,
            statusCompactEpoch: sCompact,
            prefetched: false,
          });
          setState({
            read: {
              sessionId,
              reading,
              source,
              updatedAt,
              routeKey,
              compactEpoch: effectEpoch,
              statusCompactEpoch: sCompact,
              status: prefetched.value,
              settled: true,
            },
            retained:
              prefetched.value !== null
                ? {
                    sessionId,
                    value: prefetched.value,
                    reading,
                    updatedAt,
                    routeKey,
                    statusRouteKey: sRoute,
                    compactEpoch: effectEpoch,
                    statusCompactEpoch: sCompact,
                  }
                : null,
          });
          return undefined;
        }
        // The reading, timestamp, route, or compaction epoch moved between prefetch and mount:
        // drop only an unshared stale prefetch entry (never a newer non-prefetched cache entry)
        // and fetch fresh; keep compatible proportions drawn meanwhile.
        if (prefetchedEntry.ownerRefs.size <= 1) {
          contextStatusPrefetched.delete(sessionId);
          const cached = contextStatuses.peek(sessionId);
          if (cached?.prefetched && cached.prefetchGen === prefetchedEntry.gen) {
            contextStatuses.delete(sessionId);
          }
        }
        const prefetchedMeta: DrawableContextMeta = {
          reading: prefetched.reading,
          routeKey: prefetchedEntry.dispatchedRouteKey,
          statusRouteKey: prefetched.statusRouteKey,
          compactEpoch: prefetchedEntry.compactEpoch,
          statusCompactEpoch: prefetched.statusCompactEpoch,
        };
        if (statusCompatibleAsFallback(sessionId, prefetched.value, prefetchedMeta, targetSnapshot)) {
          setState({
            read: {
              sessionId,
              reading,
              source,
              updatedAt,
              routeKey,
              compactEpoch: prefetchedEntry.compactEpoch,
              statusCompactEpoch: prefetched.statusCompactEpoch,
              status: prefetched.value,
              settled: false,
            },
            retained: {
              sessionId,
              value: prefetched.value,
              reading: prefetched.reading,
              updatedAt: prefetched.updatedAt,
              routeKey: prefetchedEntry.dispatchedRouteKey,
              statusRouteKey: prefetched.statusRouteKey,
              compactEpoch: prefetchedEntry.compactEpoch,
              statusCompactEpoch: prefetched.statusCompactEpoch,
            },
          });
        }
      } else if (prefetchedEntry.ownerRefs.size === 0) {
        contextStatusPrefetched.delete(sessionId);
      }
    } else {
      const stalePrefetchedEntry = contextStatusPrefetched.get(sessionId);
      if (stalePrefetchedEntry && stalePrefetchedEntry.ownerRefs.size === 0) {
        cancelPrefetchEntry(stalePrefetchedEntry);
      }
    }
    let current = true;
    const cachedNow = contextStatuses.peek(sessionId);
    const hasExactCached = cachedNow !== undefined && cachedMatchesExact(cachedNow, targetSnapshot);
    const candidateInflight = initialForSession && !hasExactCached ? contextStatusInFlight.get(sessionId) : undefined;
    const inflight =
      candidateInflight &&
      !candidateInflight.cancelled &&
      !isBehindCompactEpoch(null, candidateInflight.compactEpoch, effectEpoch) &&
      (candidateInflight.dispatchedReading === undefined || candidateInflight.dispatchedReading === reading) &&
      (candidateInflight.dispatchedSource === undefined || candidateInflight.dispatchedSource === source) &&
      (candidateInflight.dispatchedUpdatedAt === undefined ||
        candidateInflight.dispatchedUpdatedAt === null ||
        updatedAt === null ||
        candidateInflight.dispatchedUpdatedAt === updatedAt) &&
      (!routeKey || !candidateInflight.dispatchedRouteKey || candidateInflight.dispatchedRouteKey === routeKey)
        ? candidateInflight
        : undefined;
    if (inflight) {
      inflight.adopted = true;
      inflight.consumedCount += 1;
    } else {
      const stalePrefetch = contextStatusInFlight.get(sessionId);
      if (stalePrefetch && !stalePrefetch.adopted && stalePrefetch.ownerRefs.size === 0) {
        cancelPrefetchEntry(stalePrefetch);
      }
    }
    const liveTarget = (): ContextMeasurementTarget => ({
      ...targetSnapshot,
      compactEpoch: effectiveCompactEpoch(sessionId, catalogEpoch),
    });
    const fetchFresh = (): Promise<PrefetchOutcome> => {
      const freshGen = nextContextStatusGen(sessionId);
      return Promise.resolve(window.mixdogDesktop.invokeCapability({ capability: 'contextStatus', sessionId }))
        .then(
          (result): PrefetchOutcome => ({ ok: true, value: result?.value ?? null }),
          (): PrefetchOutcome => ({ ok: false, value: null })
        )
        .then((outcome) => {
          if (contextStatusLatestGen.get(sessionId) !== freshGen) return outcome;
          if (!outcome.ok) {
            contextStatuses.delete(sessionId);
            return outcome;
          }
          const value = outcome.value;
          const sRoute = statusRouteKey(value);
          const sCompact = statusCompactCount(value);
          const checkTarget = liveTarget();
          if (statusMatchesTarget(sessionId, value, { compactEpoch: effectEpoch }, checkTarget)) {
            recordObservedCompactEpoch(sessionId, sCompact);
            contextStatuses.set(sessionId, {
              value,
              reading,
              source,
              updatedAt,
              routeKey,
              statusRouteKey: sRoute,
              compactEpoch: checkTarget.compactEpoch,
              statusCompactEpoch: sCompact,
              prefetched: false,
            });
          } else {
            const info = statusMeasurementInfo(value);
            const replyMeta: DrawableContextMeta = {
              reading: info.reading !== undefined ? info.reading : reading,
              routeKey: '',
              statusRouteKey: sRoute,
              compactEpoch: effectEpoch,
              statusCompactEpoch: sCompact,
            };
            if (statusCompatibleAsFallback(sessionId, value, replyMeta, checkTarget)) {
              recordObservedCompactEpoch(sessionId, sCompact);
              contextStatuses.set(sessionId, {
                value,
                reading: replyMeta.reading,
                source: info.source ?? source,
                updatedAt: info.updatedAt !== undefined ? info.updatedAt : null,
                routeKey: sRoute || routeKey,
                statusRouteKey: sRoute,
                compactEpoch: checkTarget.compactEpoch,
                statusCompactEpoch: sCompact,
                prefetched: false,
              });
            } else {
              contextStatuses.delete(sessionId);
            }
          }
          return outcome;
        });
    };
    const request: Promise<PrefetchOutcome> = inflight
      ? inflight.request.then((outcome) => {
          if (!outcome.ok) {
            if (contextStatusLatestGen.get(sessionId) === inflight.gen) contextStatuses.delete(sessionId);
            return outcome;
          }
          const checkTarget = liveTarget();
          if (statusMatchesTarget(sessionId, outcome.value, prefetchDispatchedMeta(inflight), checkTarget)) {
            const sCompact = statusCompactCount(outcome.value);
            recordObservedCompactEpoch(sessionId, sCompact);
            if (contextStatusLatestGen.get(sessionId) === inflight.gen) {
              contextStatuses.set(sessionId, {
                value: outcome.value,
                reading,
                source,
                updatedAt,
                routeKey,
                statusRouteKey: statusRouteKey(outcome.value),
                compactEpoch: checkTarget.compactEpoch,
                statusCompactEpoch: sCompact,
                prefetched: false,
              });
            }
            return outcome;
          }
          if (!current) return outcome;
          const info = statusMeasurementInfo(outcome.value);
          const sCompact = statusCompactCount(outcome.value);
          const outcomeMeta: DrawableContextMeta = {
            reading: info.reading !== undefined ? info.reading : (inflight.dispatchedReading ?? null),
            routeKey: inflight.dispatchedRouteKey,
            statusRouteKey: statusRouteKey(outcome.value),
            compactEpoch: inflight.compactEpoch,
            statusCompactEpoch: sCompact,
          };
          if (statusCompatibleAsFallback(sessionId, outcome.value, outcomeMeta, checkTarget)) {
            recordObservedCompactEpoch(sessionId, sCompact);
            setState({
              read: {
                sessionId,
                reading,
                source,
                updatedAt,
                routeKey,
                compactEpoch: outcomeMeta.compactEpoch,
                statusCompactEpoch: outcomeMeta.statusCompactEpoch,
                status: outcome.value,
                settled: false,
              },
              retained: {
                sessionId,
                value: outcome.value,
                reading: outcomeMeta.reading,
                updatedAt: info.updatedAt ?? null,
                routeKey: outcomeMeta.routeKey,
                statusRouteKey: outcomeMeta.statusRouteKey,
                compactEpoch: outcomeMeta.compactEpoch,
                statusCompactEpoch: outcomeMeta.statusCompactEpoch,
              },
            });
          }
          return fetchFresh();
        })
      : fetchFresh();
    void request.then((outcome) => {
      if (!current) return;
      const checkTarget = liveTarget();
      if (!outcome.ok) {
        setState({
          read: {
            sessionId,
            reading,
            source,
            updatedAt,
            routeKey,
            compactEpoch: checkTarget.compactEpoch,
            statusCompactEpoch: null,
            status: null,
            settled: true,
          },
          retained: null,
        });
        return;
      }
      const value = outcome.value;
      const sRoute = statusRouteKey(value);
      const sCompact = statusCompactCount(value);
      const exact = statusMatchesTarget(sessionId, value, { compactEpoch: effectEpoch }, checkTarget);
      const info = statusMeasurementInfo(value);
      const replyMeta: DrawableContextMeta = {
        reading: info.reading !== undefined ? info.reading : reading,
        routeKey: exact ? routeKey : '',
        statusRouteKey: sRoute,
        compactEpoch: effectEpoch,
        statusCompactEpoch: sCompact,
      };
      const usable = exact || statusCompatibleAsFallback(sessionId, value, replyMeta, checkTarget);
      if (usable) recordObservedCompactEpoch(sessionId, sCompact);
      const shownValue = usable ? value : null;
      setState({
        read: {
          sessionId,
          reading,
          source,
          updatedAt,
          routeKey,
          compactEpoch: checkTarget.compactEpoch,
          statusCompactEpoch: usable ? sCompact : null,
          status: shownValue,
          settled: true,
        },
        retained:
          shownValue !== null
            ? {
                sessionId,
                value: shownValue,
                reading: exact ? reading : replyMeta.reading,
                updatedAt: exact ? updatedAt : (info.updatedAt ?? null),
                routeKey: exact ? routeKey : sRoute || routeKey,
                statusRouteKey: sRoute,
                compactEpoch: checkTarget.compactEpoch,
                statusCompactEpoch: sCompact,
              }
            : null,
      });
    });
    return () => {
      current = false;
    };
  }, [open, sessionId, reading, source, updatedAt, routeKey, catalogEpoch, shown]);
  if (!shown) return { status: null, loading: false };
  const crossingNumericToNull =
    reading === null && lastEffectRef.current?.sessionId === sessionId && lastEffectRef.current.reading !== null;
  if (crossingNumericToNull) {
    return { status: null, loading: Boolean(open && sessionId) };
  }
  const { read, retained } = state;
  const readMatches =
    read?.sessionId === sessionId &&
    read.reading === reading &&
    read.source === source &&
    read.updatedAt === updatedAt &&
    read.routeKey === routeKey &&
    !isBehindCompactEpoch(read.statusCompactEpoch, read.compactEpoch, compactEpoch);
  if (readMatches && read.settled) {
    return { status: read.status ?? null, loading: false };
  }
  const initialMountRender = lastEffectRef.current?.sessionId !== sessionId;
  const prefetchedEntry = initialMountRender && sessionId ? contextStatusPrefetched.get(sessionId) : undefined;
  const prefetchedSettled = prefetchedEntry && !prefetchedEntry.cancelled ? prefetchedEntry.settled : null;
  if (
    prefetchedEntry &&
    prefetchedSettled !== null &&
    statusMatchesTarget(sessionId, prefetchedSettled.value, prefetchDispatchedMeta(prefetchedEntry), target)
  ) {
    return { status: prefetchedSettled.value ?? null, loading: false };
  }
  const cached = sessionId ? contextStatuses.peek(sessionId) : undefined;
  if (cached !== undefined && cachedMatchesExact(cached, target)) {
    return { status: cached.value ?? null, loading: false };
  }
  if (readMatches) {
    return { status: read.status ?? null, loading: true };
  }
  // While the fresh status is in flight, keep compatible proportions drawn over the new target
  // so the bar and rows do not blink with every request or across warm remounts. Incompatible
  // compaction or route boundaries draw nothing of the old window.
  if (open) {
    const retainedCandidate =
      retained?.sessionId === sessionId && statusCompatibleAsFallback(sessionId, retained.value, retained, target)
        ? retained
        : null;
    const prefetchedFallback =
      prefetchedEntry &&
      prefetchedSettled?.value &&
      statusCompatibleAsFallback(
        sessionId,
        prefetchedSettled.value,
        {
          reading: prefetchedSettled.reading,
          routeKey: prefetchedEntry.dispatchedRouteKey,
          statusRouteKey: prefetchedSettled.statusRouteKey,
          compactEpoch: prefetchedEntry.compactEpoch,
          statusCompactEpoch: prefetchedSettled.statusCompactEpoch,
        },
        target
      )
        ? { value: prefetchedSettled.value, updatedAt: prefetchedSettled.updatedAt }
        : null;
    const cachedCandidate =
      cached?.value && !cached.prefetched && statusCompatibleAsFallback(sessionId, cached.value, cached, target)
        ? cached
        : null;
    const bestCached =
      prefetchedFallback && cachedCandidate
        ? (cachedCandidate.updatedAt ?? -1) > (prefetchedFallback.updatedAt ?? -1)
          ? cachedCandidate
          : prefetchedFallback
        : (prefetchedFallback ?? cachedCandidate);
    const fallback =
      retainedCandidate && bestCached
        ? (bestCached.updatedAt ?? -1) > (retainedCandidate.updatedAt ?? -1)
          ? bestCached.value
          : retainedCandidate.value
        : (retainedCandidate?.value ?? bestCached?.value ?? null);
    if (fallback) return { status: fallback, loading: true };
  }
  return { status: null, loading: Boolean(open && sessionId) };
}

/** The Context category: how full the window is, as its figures, a bar of
 *  what it holds and a row for each kind, with the gauge's two actions.
 *  Absent while the session's window size is unknown. */
/** What a compaction left the window holding (`usedSource: post_compact`), until a request measures it. */
function postCompactTokens(status: unknown): number | null {
  const context = status && typeof status === 'object' ? (status as Record<string, unknown>) : {};
  const tokens = Number(context.usedTokens);
  return context.usedSource === 'post_compact' && tokens > 0 ? tokens : null;
}

export function ContextSection({
  open,
  onToggle,
  snapshot,
  onViewDetails,
}: {
  open: boolean;
  onToggle(): void;
  snapshot: Snapshot;
  onViewDetails(): void;
}) {
  const usage = useContextUsage(snapshot);
  const sessionId = String(snapshot.sessionId || '');
  const shown = usage.limit > 0;
  const routeKey = contextRouteKey(snapshot.sessionProvider ?? snapshot.provider, snapshot.sessionModel ?? snapshot.model);
  const { status, loading: statusLoading } = useContextStatus(
    sessionId,
    open || usage.used === null,
    usage.used,
    shown,
    usage.source,
    usage.updatedAt,
    routeKey
  );
  if (!shown) return null;
  // After a compaction, until the next request, the status states what the window holds in the provider's tokens: the
  // kinds divide that figure, as they divide a reading.
  const compacted = usage.used === null ? postCompactTokens(status) : null;
  const mix = status ? contextMix(status, usage.limit, usage.used ?? compacted, isAgentSession(snapshot)) : null;
  // A window with no reading (an agent that reports none; after a compaction, until the next request): the head
  // shows what its kinds are estimated to hold, marked as an estimate, so it and the rows under it agree.
  const estimate = usage.used === null && mix ? mix.held : null;
  const used = usage.used ?? estimate;
  const percent = usage.percent ?? (estimate === null ? null : (estimate / usage.limit) * 100);
  const held = mix ? rankContextCategories(mix.categories) : [];
  const segments = held;
  const parts = mix && (mix.categorized > 0 || mix.held === 0) ? held : [];
  if (parts.length > 0) rememberContextPartCount(sessionId, parts.length);
  const knownParts = sessionId ? contextPartCounts.get(sessionId) : undefined;
  // Retain only this session's own known height while awaiting a matching reading
  // (never guess from another session's category count).
  const reservedContextHeight =
    open && statusLoading && parts.length === 0 && knownParts ? 14 + knownParts * 26 : undefined;
  const share = (tokens: number) => (mix && mix.windowTokens > 0 ? (tokens / mix.windowTokens) * 100 : 0);
  const usedPrefix = estimate === null ? '' : '~';
  const usedLabel = used === null ? '—' : `${usedPrefix}${compactTokens(used)}`;
  return (
    <RailSection
      category="context"
      title={t('Context')}
      // The window's figures as its rows write them: 19k / 256k · 7.5%.
      meta={
        <span title={estimate === null ? usage.title : t('Estimated usage by category')}>
          {`${usedLabel} / ${compactTokens(usage.limit)}${percent === null ? '' : ' · '}`}
          {percent !== null && (
            <span className="session-rail-context-percent" data-tone={usage.tone || undefined}>
              {`${percent.toFixed(1)}%`}
            </span>
          )}
        </span>
      }
      open={open}
      onToggle={onToggle}
      foot={
        <>
          <button
            type="button"
            className="composer-island-button"
            disabled={!usage.compactApplies || usage.compactBusy}
            onClick={() => {
              if (usage.compactApplies && !usage.compactBusy) void usage.compact();
            }}
          >
            <FoldVertical size={14} aria-hidden="true" />
            <span>{t('Compact')}</span>
          </button>
          <span className="session-rail-ft-end">
            <button type="button" className="composer-island-button" onClick={onViewDetails}>
              <ListTree size={14} aria-hidden="true" />
              <span>{t('View context details')}</span>
            </button>
          </span>
        </>
      }
    >
      <div
        className="session-rail-context"
        aria-busy={statusLoading || undefined}
        data-refreshing={statusLoading && parts.length > 0 ? 'true' : undefined}
        style={reservedContextHeight ? { minHeight: `${reservedContextHeight}px` } : undefined}
      >
        {/* biome-ignore lint/a11y/useSemanticElements: multi-segment stacked bar; native <meter> cannot render child category segments. */}
        <div
          className="session-rail-meter"
          data-tone={usage.tone || undefined}
          role="meter"
          aria-label={t('Context usage')}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={percent ?? undefined}
        >
          {segments.length > 0 ? (
            // What the window holds, a colour for each kind, inside the held share so the slivers' least width comes out
            // of it; the track left over at the end is free space.
            <span
              className="session-rail-meter-held"
              style={{ width: `${share(segments.reduce((sum, category) => sum + category.tokens, 0))}%` }}
            >
              {segments.map((category) => (
                <b key={category.key} data-context-key={category.key} style={{ flexGrow: category.tokens }} />
              ))}
            </span>
          ) : (
            <i style={{ width: `${Math.min(100, percent ?? 0)}%` }} />
          )}
        </div>
        {parts.map((part) => (
          <div
            key={part.key}
            className="session-rail-row session-rail-part"
            data-context-key={part.key}
            data-zero={part.tokens === 0 || undefined}
          >
            <i className="session-rail-swatch" aria-hidden="true" />
            <span className="session-rail-cut">{part.label}</span>
            <span className="session-rail-grow" />
            <span className="session-rail-num">{compactTokens(part.tokens)}</span>
            <span className="session-rail-num session-rail-share">{`${share(part.tokens).toFixed(1)}%`}</span>
          </div>
        ))}
      </div>
    </RailSection>
  );
}

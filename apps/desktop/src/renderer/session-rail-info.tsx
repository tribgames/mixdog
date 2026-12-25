// The session panel's Info category (project, branch, model, workflow,
// delegation and usage, each row opening the composer's own picker as a popup
// under it) and its Context category.
import { Activity, CalendarClock, Folder, FoldVertical, GitBranch, ListTree, Users, Workflow, X } from 'lucide-react';
import {
  type ComponentProps,
  createContext,
  type ReactNode,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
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
import { compactTokens, contextMix, isAgentSession, postCompactTokens } from './ContextBody';
import { rankContextCategories, useRowOrder } from './ContextInspector';
import { projectContextChoice } from './composer-support';
import { FittedReadout, liveTokensPerSecond, sameLiveSample, usageWithCostVariants } from './composer-usage-readout';
import { usageSlice, usePaneSpinner } from './desktop-snapshot-store';
import type { Snapshot } from './desktop-types';
import { t } from './i18n';
import { safeLocalStorage } from './local-storage';
import { isMobileDeviceSurface, isMobileRemoteSurface } from './mobile-surface';
import { BranchChip } from './BranchChip';
import { type SessionDockOpen, storedRightDockCoversSession } from './boot-session-read';
import { ModelSelector, useDraftRouteChoices } from './model-controls';
import { showLocalizedErrorToast } from './notifications';
import { OpenSelect } from './OpenSelect';
import { projectIdentity } from './project-catalog-cache';
import { record } from './record-utils';
import { RendererLruCache } from './renderer-lru-cache';
import type { RouteSessionChoice } from './route-editor-panes';
import { isSessionRailSectionShown } from './session-rail-folds';
import { isSessionRailOpen } from './session-rail-layout';
import { openOnArrow, RailPickMark, RailSection, useRailSlice } from './session-rail-parts';
import { getSessionPanelShown } from './side-panel-preferences';
import {
  effectiveSessionCompactEpoch,
  notifyObservedSessionCompactEpoch,
  onSessionCompactEpochAdvance,
  recordObservedSessionCompactEpoch,
  registerCompactEpochPinCheck,
  sessionCompactEpoch,
  useEffectiveSessionCompactEpoch,
} from './session-glance-store';
import { groupProjectSessions } from './session-sidebar-sections';
import { sessionProjectMove } from './session-project-move';
import { defaultSessionLaneStore } from './session-lane-store';
import { contextMetrics, useContextUsage } from './transcript-status';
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
  groups,
  onMoveSessionToProject,
  onAddProject,
}: {
  sessionId: string;
  workspace: unknown;
  projectPath: string;
  projectLabel: string;
  projects: DesktopProjectSummary[];
  groups: ReturnType<typeof groupProjectSessions>;
  onMoveSessionToProject?: (sessionId: string, projectPath: string) => Promise<void>;
  onAddProject?: (onAdded?: (projectPath: string) => void) => void;
}) {
  const [moving, setMoving] = useState<{ sessionId: string; path: string } | null>(null);
  const moveState = sessionProjectMove(workspace);
  const { failed } = moveState;
  // An idle move also publishes a pending target, but finishes before its call answers.
  const pending =
    moving?.sessionId === sessionId && moving.path === (moveState.pending?.projectPath ?? '')
      ? null
      : moveState.pending;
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
    const request = { sessionId, path };
    setMoving(request);
    void onMoveSessionToProject(sessionId, path)
      .catch((reason: unknown) => showLocalizedErrorToast(reason))
      .finally(() => setMoving((current) => (current === request ? null : current)));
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
          <div className="session-rail-branch">
            <BranchChip
              sessionId=""
              draftId={draft.draftId}
              projectPath={projectPath}
              disabled={draft.routeDisabled}
              emptyTrigger={projectPath ? <EmptyBranchRow /> : undefined}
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
          </div>
        </>
      )}
      <RailModelRow model={model} agentMode={false} answersModelPickerRequests={answersModelPickerRequests} />
      {draft.contextControls && choices.map((choice) => <ChoiceRow key={choice.id} choice={choice} />)}
      <EmptyUsageRow />
    </RailSection>
  );
}

function EmptyBranchRow() {
  return (
    <div className="session-rail-row session-rail-muted">
      <GitBranch size={14} className="session-rail-ic" aria-hidden="true" />
      <span className="session-rail-cut">{t('Branch')} —</span>
    </div>
  );
}

export function InfoSection({
  open,
  onToggle,
  sessionId,
  workspace,
  projectPath: listedPath,
  projectLabel: listedLabel,
  routeProject,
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
  sessionId: string;
  workspace: DesktopSessionWorkspace | null;
  projectPath: string;
  projectLabel: string;
  routeProject?: string;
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
  const groups = useMemo(() => groupProjectSessions(projects, []), [projects]);
  const livePath = workspace?.projectPath ?? routeProject;
  const liveKey = projectIdentity(livePath);
  const live = groups.find((group) => group.key === liveKey);
  const projectPath = livePath == null ? listedPath : (live?.path ?? '');
  const projectLabel = livePath == null ? listedLabel : (live?.name ?? '');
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
        groups={groups}
        onMoveSessionToProject={onMoveSessionToProject}
        onAddProject={onAddProject}
      />
      {!agentMode && (
        <div className="session-rail-branch">
          <BranchIslandSegment
            sessionId={sessionId}
            workspace={workspace}
            projectPath={projectPath}
            locked={locked}
            onViewChanges={onViewChanges}
            onFlash={onFlash}
            emptyTrigger={sessionId && projectPath && !routines ? <EmptyBranchRow /> : undefined}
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
        </div>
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
        <RailUsageRow sessionId={sessionId} onOpen={() => onOpenCommandSurface('stats')} />
      )}
    </RailSection>
  );
}

function UsageMark() {
  return (
    <>
      <Activity size={14} className="session-rail-ic" aria-hidden="true" />
      <span className="sr-only">{t('Usage')}</span>
    </>
  );
}

function EmptyUsageRow() {
  return (
    <div className="session-rail-row session-rail-usage">
      <UsageMark />
    </div>
  );
}

/** Info's Usage row: the session's totals and the running turn's live rate, which only this row hears. */
function RailUsageRow({ sessionId, onOpen }: { sessionId: string; onOpen(): void }) {
  const snapshot = useRailSlice(sessionId, usageSlice);
  const liveSpeed = liveTokensPerSecond(usePaneSpinner(sessionId, undefined, sameLiveSample));
  const usage = usageWithCostVariants(snapshot, liveSpeed);
  if (!usage.some((items) => items.length > 0)) return <EmptyUsageRow />;
  return (
    <button type="button" className="session-rail-row session-rail-usage" title={t('Open usage')} onClick={onOpen}>
      <UsageMark />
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
  /** Warm without pinning an owner lease (used by startup/click preloads before a pane mounts). */
  unleased?: boolean;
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
  gen: number;
  reading: number | null;
  source: ContextMeasurementSource;
  updatedAt: number | null;
  routeKey: string;
  statusRouteKey: string;
  compactEpoch: number | null;
  statusCompactEpoch: number | null;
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
  adoptedTarget: ContextMeasurementTarget | null;
  compactEpoch: number | null;
  request: Promise<PrefetchOutcome>;
  settled: SettledPrefetchPayload | null;
  ownerRefs: Map<object, Set<symbol>>;
  consumedCount: number;
  adopted: boolean;
  eligible: boolean;
  cancelled: boolean;
  waiters: Set<(reason: PrefetchSettleReason) => void>;
};

export const ContextPrefetchOwnerContext = createContext<object | undefined>(undefined);

const ownerBoundaryState = new WeakMap<object, { sessionId: string; reading: number | null; floorGen: number }>();

function ownerMinGen(owner: object | undefined, sessionId: string): number {
  if (!owner || !sessionId) return 0;
  const state = ownerBoundaryState.get(owner);
  return state && state.sessionId === sessionId ? state.floorGen : 0;
}

/** Records the current measurement observed by a prefetch owner so crossing numeric -> null
 *  advances that owner's generation floor before drawability or handover checks run, and
 *  switching to another session clears the prior session's floor state. */
export function recordContextPrefetchOwnerReading(
  owner: object | undefined,
  sessionId: string,
  reading: number | null | undefined,
  hadNumericStatus = false
): void {
  if (!owner) return;
  if (!sessionId) {
    ownerBoundaryState.delete(owner);
    return;
  }
  const prev = ownerBoundaryState.get(owner);
  if (prev && prev.sessionId !== sessionId) {
    ownerBoundaryState.delete(owner);
  }
  if (reading === undefined) return;
  const current = ownerBoundaryState.get(owner);
  const sameSession = current?.sessionId === sessionId;
  let floorGen = sameSession ? current.floorGen : 0;
  if (reading === null) {
    const ownsPreBoundary = [...inFlightEntries(sessionId), ...prefetchedEntries(sessionId)].some(
      (entry) =>
        entry.ownerRefs.has(owner) &&
        entryPreBoundary(entry) &&
        (hadNumericStatus || entry.dispatchedReading !== undefined || entry.settled !== null)
    );
    if ((sameSession && current.reading !== null) || ownsPreBoundary) {
      floorGen = Math.max(floorGen, contextStatusGenSeq);
    }
  }
  ownerBoundaryState.set(owner, { sessionId, reading, floorGen });
}

/** The last settled context status read of each session, tied to the reading,
 *  route, and compaction epoch it describes: another mount takes it directly
 *  for a matching measurement, or keeps compatible proportions drawn while a
 *  newer reading's status is in flight. */
const contextStatuses = new RendererLruCache<string, CachedContextStatus>({
  name: 'session-rail-context',
  maxEntries: 64,
  maxChars: 256 * 1024,
  measure: (entry, key) => key.length + JSON.stringify(entry.value ?? null).length,
});

const inspectionOf = (status: unknown) => record(record(status).inspection);

/** Asks for a session's context status with the categories the context window lists; `whenCounted` waits until the core
 *  has counted what it can of them. Of the entries only the request's own framing is kept, which an agent's session
 *  leaves out of its figures: no row lists the rest. */
function readContextStatus(sessionId: string, whenCounted?: true): Promise<unknown> {
  return Promise.resolve(
    window.mixdogDesktop.invokeCapability({
      capability: 'contextStatus',
      sessionId,
      args: [whenCounted ? { inspect: true, whenCounted } : { inspect: true }],
    })
  ).then((result) => {
    const value = result?.value ?? null;
    const { entries } = inspectionOf(value);
    if (!Array.isArray(entries)) return value;
    const framing = entries.filter((entry) => record(entry).group === 'overhead');
    return { ...record(value), inspection: { ...inspectionOf(value), entries: framing } };
  });
}

/** `status` with the figures the core was still counting, from the read it answers once it has them; without an answer the
 *  estimates stay. */
function useCountedContext(sessionId: string, status: unknown): unknown {
  const [counted, setCounted] = useState<{ of: unknown; status: unknown } | null>(null);
  useEffect(() => {
    if (inspectionOf(status).counting !== true) return undefined;
    let current = true;
    readContextStatus(sessionId, true).then(
      (value) => {
        if (!current || inspectionOf(value).revision !== inspectionOf(status).revision) return;
        const cached = contextStatuses.peek(sessionId);
        if (cached && cached.value === status) contextStatuses.set(sessionId, { ...cached, value });
        setCounted({ of: status, status: value });
      },
      () => undefined
    );
    return () => {
      current = false;
    };
  }, [sessionId, status]);
  return counted && counted.of === status ? counted.status : status;
}

const contextStatusInFlight = new Map<string, Set<PrefetchEntry>>();
const contextStatusPrefetched = new Map<string, Set<PrefetchEntry>>();
const contextStatusLatestGen = new Map<string, number>();
const activeContextSessionCounts = new Map<string, number>();
let contextStatusGenSeq = 0;

export const SESSION_RAIL_CONTEXT_PARTS_KEY = 'mixdog.desktop.session-rail-context-parts.v1';
const CONTEXT_PART_COUNTS_MAX = 200;
let parsedContextPartCountsStorage: Storage | null = null;
let parsedContextPartCountsRaw = '';
let parsedContextPartCounts = new Map<string, number>();
let parsedContextPartCountsNewest = '';
const memoryContextPartCounts = new Map<string, number>();

function isSessionFencePinned(sessionId: string): boolean {
  return (
    (activeContextSessionCounts.get(sessionId) ?? 0) > 0 ||
    contextStatusInFlight.has(sessionId) ||
    contextStatusPrefetched.has(sessionId) ||
    contextStatuses.peek(sessionId) !== undefined
  );
}

registerCompactEpochPinCheck(isSessionFencePinned);

function addPrefetchEntry(map: Map<string, Set<PrefetchEntry>>, entry: PrefetchEntry): void {
  let set = map.get(entry.sessionId);
  if (!set) {
    set = new Set();
    map.set(entry.sessionId, set);
  }
  set.add(entry);
}

function removePrefetchEntry(map: Map<string, Set<PrefetchEntry>>, entry: PrefetchEntry): void {
  const set = map.get(entry.sessionId);
  if (!set) return;
  set.delete(entry);
  if (set.size === 0) map.delete(entry.sessionId);
}

function inFlightEntries(sessionId: string): PrefetchEntry[] {
  const set = sessionId ? contextStatusInFlight.get(sessionId) : undefined;
  return set ? [...set] : [];
}

function prefetchedEntries(sessionId: string): PrefetchEntry[] {
  const set = sessionId ? contextStatusPrefetched.get(sessionId) : undefined;
  return set ? [...set] : [];
}

/** Drops the session's settled prefetches no pane holds a lease on. */
function cancelUnownedPrefetched(sessionId: string): void {
  for (const unconsumedPrefetch of prefetchedEntries(sessionId)) {
    if (unconsumedPrefetch.ownerRefs.size === 0) {
      cancelPrefetchEntry(unconsumedPrefetch);
    }
  }
}

/** Drops the session's in-flight prefetches no read adopted and no pane holds a lease on. */
function cancelUnadoptedInFlight(sessionId: string): void {
  for (const pendingPrefetch of inFlightEntries(sessionId)) {
    if (!pendingPrefetch.adopted && pendingPrefetch.ownerRefs.size === 0) {
      cancelPrefetchEntry(pendingPrefetch);
    }
  }
}

function evictBehindCompactEpoch(sessionId: string, epoch: number, excludeEntry?: PrefetchEntry): void {
  const cached = contextStatuses.peek(sessionId);
  if (cached && isBehindCompactEpoch(cached.statusCompactEpoch, cached.compactEpoch, epoch)) {
    contextStatuses.delete(sessionId);
  }
  for (const prefetched of prefetchedEntries(sessionId)) {
    if (prefetched === excludeEntry) continue;
    if (isBehindCompactEpoch(prefetched.settled?.statusCompactEpoch ?? null, prefetched.compactEpoch, epoch)) {
      cancelPrefetchEntry(prefetched);
    }
  }
  for (const inflight of inFlightEntries(sessionId)) {
    if (inflight === excludeEntry) continue;
    if (!inflight.adopted && isBehindCompactEpoch(null, inflight.compactEpoch, epoch)) {
      cancelPrefetchEntry(inflight);
    }
  }
}

/** When the compaction a status reply was read after last changed the context. */
function statusCompactedAt(status: unknown): number | null {
  const compaction = status && typeof status === 'object' ? (status as Record<string, unknown>).compaction : null;
  if (!compaction || typeof compaction !== 'object') return null;
  const record = compaction as Record<string, unknown>;
  return positiveFiniteOrNull(Math.max(Number(record.lastChangedAt) || 0, Number(record.lastCompactAt) || 0));
}

/** Whether the session's lane already holds a request reading taken after what a status reply states (its measurement,
 *  else its compaction): a reply read before that request says nothing about the reading. */
function laneReadingOutdates(sessionId: string, status: unknown, statedAt: number | null | undefined): boolean {
  const stats = defaultSessionLaneStore.get(sessionId)?.stats as Record<string, unknown> | undefined;
  if (stats?.currentContextSource !== 'last_api_request') return false;
  const readAt = positiveFiniteOrNull(stats.currentContextUpdatedAt);
  const replyAt = statedAt ?? statusCompactedAt(status);
  return readAt !== null && replyAt !== null && readAt > replyAt;
}

function recordObservedCompactEpoch(
  sessionId: string,
  epoch: number | null,
  notify = true,
  excludeEntry?: PrefetchEntry,
  statusValue?: unknown
): void {
  if (!sessionId || epoch === null) return;
  const advanced = recordObservedSessionCompactEpoch(sessionId, epoch);
  if (!notify) return;
  const info = statusValue !== undefined ? statusMeasurementInfo(statusValue) : undefined;
  const observed =
    info &&
    (info.reading !== undefined || info.source !== undefined || info.updatedAt !== undefined) &&
    !laneReadingOutdates(sessionId, statusValue, info.updatedAt)
      ? info
      : undefined;
  if (advanced) {
    evictBehindCompactEpoch(sessionId, epoch, excludeEntry);
    notifyObservedSessionCompactEpoch(sessionId, epoch, observed);
    return;
  }
  if (observed !== undefined && epoch === effectiveSessionCompactEpoch(sessionId)) {
    notifyObservedSessionCompactEpoch(sessionId, epoch, observed);
  }
}

function queryCompactEpoch(sessionId: string, options: ContextStatusOptions | undefined): number | null {
  const catalogEpoch = options?.compactEpoch !== undefined ? options.compactEpoch : sessionCompactEpoch(sessionId);
  return effectiveSessionCompactEpoch(sessionId, catalogEpoch);
}

function queryTarget(
  reading: number | null | undefined,
  options: ContextStatusOptions | undefined,
  compactEpoch: number | null
): ContextMeasurementTarget | null {
  if (reading === undefined) return null;
  return {
    reading,
    source: options?.source ?? (reading === null ? 'pending' : 'last_api_request'),
    updatedAt: options?.updatedAt ?? null,
    routeKey: options?.routeKey ?? '',
    compactEpoch,
  };
}

function settleCompactEpoch(statusCompact: number | null, liveEpoch: number | null): number | null {
  return statusCompact !== null && (liveEpoch === null || statusCompact > liveEpoch) ? statusCompact : liveEpoch;
}

function entryPreBoundary(entry: PrefetchEntry): boolean {
  return entry.dispatchedReading !== null || (entry.settled !== null && entry.settled.reading !== null);
}

function newerOf<T extends { updatedAt: number | null }>(preferred: T | null, other: T | null): T | null {
  if (!preferred || !other) return preferred ?? other;
  return (preferred.updatedAt ?? -1) > (other.updatedAt ?? -1) ? preferred : other;
}

export function useEffectiveCompactEpoch(sessionId: string): number | null {
  return useEffectiveSessionCompactEpoch(sessionId);
}

function statusMatchesSession(sessionId: string, status: unknown): boolean {
  if (!status || typeof status !== 'object') return true;
  const record = status as Record<string, unknown>;
  return !(typeof record.sessionId === 'string' && record.sessionId && record.sessionId !== sessionId);
}

function positiveFiniteOrNull(value: unknown): number | null {
  const num = Number(value);
  return Number.isFinite(num) && num > 0 ? num : null;
}

function nonNegativeFiniteOrNull(value: unknown): number | null {
  if (value === null || value === undefined || value === '' || typeof value === 'boolean') return null;
  const num = Number(value);
  return Number.isFinite(num) && num >= 0 ? num : null;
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
    const missingReading = source ? null : undefined;
    return {
      reading: source === 'last_api_request' ? tokens : missingReading,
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
  if (recordedStatusRoute && recordedStatusRoute !== targetRoute) return false;
  if (recordedRequestedRoute && recordedRequestedRoute !== targetRoute) return false;
  return true;
}

function isZeroMeasuredStatus(status: unknown): boolean {
  if (!status || typeof status !== 'object') return false;
  const measurement = (status as Record<string, unknown>).measurement;
  if (!measurement || typeof measurement !== 'object') return false;
  const rec = measurement as Record<string, unknown>;
  return rec.source === 'last_api_request' && typeof rec.tokens === 'number' && rec.tokens === 0;
}

function statusMatchesTarget(
  sessionId: string,
  status: unknown,
  dispatched: DispatchedTargetMeta,
  target: ContextMeasurementTarget
): boolean {
  if (dispatched.reading !== undefined && dispatched.reading !== target.reading) return false;
  if (dispatched.source !== undefined && dispatched.source !== target.source) return false;
  if (dispatched.reading !== undefined && (dispatched.updatedAt ?? null) !== target.updatedAt) return false;
  if (dispatched.reading !== undefined && (dispatched.routeKey ?? '') !== target.routeKey) return false;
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
  if (!statusMatchesSession(sessionId, status)) return false;
  if (status && typeof status === 'object') {
    const record = status as Record<string, unknown>;
    const measurement =
      record.measurement && typeof record.measurement === 'object'
        ? (record.measurement as Record<string, unknown>)
        : null;
    if (measurement) {
      const mSource = typeof measurement.source === 'string' ? measurement.source : '';
      const mTokens = nonNegativeFiniteOrNull(measurement.tokens);
      const mUpdatedAt = positiveFiniteOrNull(measurement.updatedAt);
      const zeroMeasured = isZeroMeasuredStatus(record);
      if (target.reading === null) {
        if (mSource === 'last_api_request' && !(zeroMeasured && target.source === 'pending')) return false;
        if (mSource && mSource !== target.source && !(zeroMeasured && target.source === 'pending')) return false;
        if (target.updatedAt !== null && mUpdatedAt !== null && mUpdatedAt !== target.updatedAt) return false;
      } else {
        if (mSource === 'pending' || mSource === 'unavailable') return false;
        if (mSource === 'last_api_request' && mTokens !== null && mTokens !== target.reading) return false;
        if (target.updatedAt !== null && mUpdatedAt !== null && mUpdatedAt !== target.updatedAt) return false;
      }
    }
    const statusSource = typeof record.usedSource === 'string' ? record.usedSource : '';
    const statusTokens = nonNegativeFiniteOrNull(record.usedTokens);
    if (target.reading === null) {
      if (statusSource === 'last_api_request' && !(isZeroMeasuredStatus(record) && target.source === 'pending')) {
        return false;
      }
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
  if (!statusMatchesSession(sessionId, status)) return false;
  if (target.reading === null) {
    // Crossing from a numeric reading into null (compaction / route reset) never reuses
    // pre-compaction proportions; refreshing within an existing null-reading regime
    // (e.g. an unavailable-usage provider whose updatedAt advances) stays drawn.
    if (meta.reading !== null) return false;
    const info = statusMeasurementInfo(status);
    if (info.source === 'last_api_request' && !(isZeroMeasuredStatus(status) && target.source === 'pending')) {
      return false;
    }
  }
  if (!routesCompatible(meta.statusRouteKey, meta.routeKey, target.routeKey)) return false;
  if (isBehindCompactEpoch(meta.statusCompactEpoch, meta.compactEpoch, target.compactEpoch)) return false;
  return true;
}

function cachedMatchesExact(cached: CachedContextStatus, target: ContextMeasurementTarget): boolean {
  return (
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
  removePrefetchEntry(contextStatusInFlight, entry);
  removePrefetchEntry(contextStatusPrefetched, entry);
  if (entry.cancelled) return;
  entry.cancelled = true;
  drainPrefetchWaiters(entry, 'cancelled');
}

onSessionCompactEpochAdvance((sessionId, epoch, source) => {
  if (source !== 'catalog') return;
  recordObservedCompactEpoch(sessionId, epoch, false);
  evictBehindCompactEpoch(sessionId, epoch);
});

function leasePrefetchEntry(entry: PrefetchEntry, owner?: object): () => void {
  const token = owner ?? {};
  const leaseId = Symbol('prefetch-lease');
  let leases = entry.ownerRefs.get(token);
  if (!leases) {
    leases = new Set();
    entry.ownerRefs.set(token, leases);
  }
  leases.add(leaseId);
  let released = false;
  return () => {
    if (released) return;
    released = true;
    const current = entry.ownerRefs.get(token);
    if (!current?.delete(leaseId)) return;
    if (current.size > 0) return;
    entry.ownerRefs.delete(token);
    if (entry.ownerRefs.size > 0) return;
    if (entry.adopted) {
      removePrefetchEntry(contextStatusPrefetched, entry);
      return;
    }
    cancelPrefetchEntry(entry);
  };
}

function entryMatchesPrefetchQuery(
  entry: PrefetchEntry,
  reading: number | null | undefined,
  options: ContextStatusOptions | undefined,
  compactEpoch: number | null,
  allowUntargeted = false
): boolean {
  if (entry.cancelled) return false;
  if (isBehindCompactEpoch(null, entry.compactEpoch, compactEpoch)) return false;
  const queryRoute = options?.routeKey ?? '';
  if (reading === undefined) {
    if (queryRoute && entry.dispatchedRouteKey && entry.dispatchedRouteKey !== queryRoute) return false;
    return true;
  }
  if (entry.dispatchedReading === undefined) {
    if (!allowUntargeted || reading === null) return false;
    if (entry.adoptedTarget !== null) {
      const querySource = options?.source ?? 'last_api_request';
      const queryUpdatedAt = options?.updatedAt ?? null;
      return (
        entry.adoptedTarget.reading === reading &&
        entry.adoptedTarget.source === querySource &&
        entry.adoptedTarget.updatedAt === queryUpdatedAt &&
        entry.adoptedTarget.routeKey === queryRoute
      );
    }
    if (queryRoute && entry.dispatchedRouteKey && entry.dispatchedRouteKey !== queryRoute) return false;
    return true;
  }
  if (entry.dispatchedReading !== reading) return false;
  const entrySource = entry.dispatchedSource ?? (entry.dispatchedReading === null ? 'pending' : 'last_api_request');
  const querySource = options?.source ?? (reading === null ? 'pending' : 'last_api_request');
  if (entrySource !== querySource) return false;
  const entryUpdatedAt = entry.dispatchedUpdatedAt ?? null;
  const queryUpdatedAt = options?.updatedAt ?? null;
  if (entryUpdatedAt !== queryUpdatedAt) return false;
  if (entry.dispatchedRouteKey !== queryRoute) return false;
  return true;
}

function findMatchingInFlight(
  sessionId: string,
  reading?: number | null,
  options?: ContextStatusOptions,
  allowUntargeted = false
): PrefetchEntry | undefined {
  const entries = inFlightEntries(sessionId);
  if (entries.length === 0) return undefined;
  const compactEpoch = queryCompactEpoch(sessionId, options);
  const minGen = ownerMinGen(options?.owner, sessionId);
  if (reading === undefined && options?.owner) {
    for (let i = entries.length - 1; i >= 0; i -= 1) {
      const entry = entries[i];
      if (
        !entry.cancelled &&
        !(minGen > 0 && entry.gen <= minGen) &&
        entry.ownerRefs.has(options.owner) &&
        !isBehindCompactEpoch(null, entry.compactEpoch, compactEpoch)
      ) {
        return entry;
      }
    }
  }
  for (let i = entries.length - 1; i >= 0; i -= 1) {
    const entry = entries[i];
    if (minGen > 0 && entry.gen <= minGen) continue;
    if (entryMatchesPrefetchQuery(entry, reading, options, compactEpoch, false)) return entry;
  }
  if (allowUntargeted && reading !== undefined && reading !== null) {
    for (let i = entries.length - 1; i >= 0; i -= 1) {
      const entry = entries[i];
      if (minGen > 0 && entry.gen <= minGen) continue;
      if (entryMatchesPrefetchQuery(entry, reading, options, compactEpoch, true)) return entry;
    }
  }
  return undefined;
}

function findMatchingPrefetched(
  sessionId: string,
  reading: number | null | undefined,
  options: ContextStatusOptions | undefined,
  target: ContextMeasurementTarget | null,
  claimUntargeted = false
): PrefetchEntry | undefined {
  const entries = prefetchedEntries(sessionId);
  if (entries.length === 0) return undefined;
  const compactEpoch = target ? target.compactEpoch : queryCompactEpoch(sessionId, options);
  const routeKey = target ? target.routeKey : (options?.routeKey ?? '');
  const minGen = ownerMinGen(options?.owner, sessionId);
  let best: PrefetchEntry | undefined;
  for (const entry of entries) {
    if (entry.cancelled || !entry.settled) continue;
    if (minGen > 0 && entry.gen <= minGen) continue;
    const settled = entry.settled;
    if (isBehindCompactEpoch(settled.statusCompactEpoch, entry.compactEpoch, compactEpoch)) continue;
    if (
      !routesCompatible(
        settled.statusRouteKey,
        entry.dispatchedRouteKey || entry.adoptedTarget?.routeKey || '',
        routeKey
      )
    ) {
      continue;
    }
    if (target === null) {
      if (reading === undefined && (!best || entry.gen > best.gen)) best = entry;
      continue;
    }
    if (entry.adoptedTarget !== null) {
      if (
        entry.adoptedTarget.reading !== target.reading ||
        entry.adoptedTarget.source !== target.source ||
        entry.adoptedTarget.updatedAt !== target.updatedAt ||
        entry.adoptedTarget.routeKey !== target.routeKey
      ) {
        continue;
      }
    }
    if (statusMatchesTarget(sessionId, settled.value, prefetchDispatchedMeta(entry), target)) {
      if (!best || entry.gen > best.gen) best = entry;
    }
  }
  if (
    best &&
    claimUntargeted &&
    best.dispatchedReading === undefined &&
    best.adoptedTarget === null &&
    target !== null
  ) {
    best.adoptedTarget = target;
  }
  return best;
}

function findBestPrefetchedFallback(
  sessionId: string,
  target: ContextMeasurementTarget,
  owner?: object
): PrefetchEntry | undefined {
  const minGen = ownerMinGen(owner, sessionId);
  let best: PrefetchEntry | undefined;
  let bestUpdatedAt = -1;
  for (const entry of prefetchedEntries(sessionId)) {
    if (!entry.settled?.value) continue;
    if (minGen > 0 && entry.gen <= minGen) continue;
    const prefetchedMeta: DrawableContextMeta = {
      reading: entry.settled.reading,
      routeKey: entry.dispatchedRouteKey || entry.adoptedTarget?.routeKey || '',
      statusRouteKey: entry.settled.statusRouteKey,
      compactEpoch: entry.compactEpoch,
      statusCompactEpoch: entry.settled.statusCompactEpoch,
    };
    if (!statusCompatibleAsFallback(sessionId, entry.settled.value, prefetchedMeta, target)) continue;
    const entryUpdatedAt = entry.settled.updatedAt ?? -1;
    if (!best || entryUpdatedAt > bestUpdatedAt || (entryUpdatedAt === bestUpdatedAt && entry.gen > best.gen)) {
      best = entry;
      bestUpdatedAt = entryUpdatedAt;
    }
  }
  return best;
}

/** Whether ContextSection can draw `sessionId` at `reading` right now without waiting for a fresh fetch. */
export function hasDrawableContextStatus(
  sessionId: string,
  reading?: number | null,
  options?: ContextStatusOptions
): boolean {
  if (!sessionId) return false;
  const compactEpoch = queryCompactEpoch(sessionId, options);
  const routeKey = options?.routeKey ?? '';
  const target = queryTarget(reading, options, compactEpoch);
  if (findMatchingPrefetched(sessionId, reading, options, target)) return true;
  const cached = contextStatuses.peek(sessionId);
  if (cached === undefined) return false;
  const minGen = ownerMinGen(options?.owner, sessionId);
  if (minGen > 0 && cached.gen <= minGen) return false;
  if (isBehindCompactEpoch(cached.statusCompactEpoch, cached.compactEpoch, compactEpoch)) return false;
  if (!routesCompatible(cached.statusRouteKey, cached.routeKey, routeKey)) return false;
  if (target === null) return true;
  if (cachedMatchesExact(cached, target)) return true;
  if (cached.reading === reading && reading === null && cached.value === null && cached.source === target.source) {
    return true;
  }
  return statusCompatibleAsFallback(sessionId, cached.value, cached, target);
}

/** True once no active entry prefetch matching the target is still in flight for `sessionId`. */
export function isContextStatusPrefetchSettled(
  sessionId: string,
  reading?: number | null,
  options?: ContextStatusOptions
): boolean {
  if (!sessionId) return true;
  return !findMatchingInFlight(sessionId, reading, options);
}

/** Invokes `onSettled` once the active entry prefetch matching the target settles or is cancelled. */
export function onContextStatusPrefetchSettled(
  sessionId: string,
  onSettled: (reason: PrefetchSettleReason) => void,
  reading?: number | null,
  options?: ContextStatusOptions
): () => void {
  const entry = sessionId ? findMatchingInFlight(sessionId, reading, options) : undefined;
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

function trimContextPartCounts(map: Map<string, number>): void {
  while (map.size > CONTEXT_PART_COUNTS_MAX) {
    const oldest = map.keys().next().value;
    if (oldest === undefined) break;
    map.delete(oldest);
  }
}

function parseContextPartCounts(raw: string): Map<string, number> {
  const map = new Map<string, number>();
  if (!raw) return map;
  try {
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return map;
    for (const [id, value] of Object.entries(parsed as Record<string, unknown>)) {
      if (id && typeof value === 'number' && Number.isInteger(value) && value > 0) {
        map.set(id, value);
      }
    }
  } catch {
    return map;
  }
  trimContextPartCounts(map);
  return map;
}

function lastMapKey(map: Map<string, number>): string {
  let last = '';
  for (const key of map.keys()) last = key;
  return last;
}

function contextPartCountStore(storage: Storage): Map<string, number> | null {
  let raw = '';
  try {
    raw = storage.getItem(SESSION_RAIL_CONTEXT_PARTS_KEY) || '';
  } catch {
    return null;
  }
  if (storage !== parsedContextPartCountsStorage) {
    parsedContextPartCountsStorage = storage;
    parsedContextPartCountsRaw = raw;
    parsedContextPartCounts = parseContextPartCounts(raw);
    parsedContextPartCountsNewest = lastMapKey(parsedContextPartCounts);
    memoryContextPartCounts.clear();
  } else if (raw !== parsedContextPartCountsRaw) {
    const previousPersisted = parsedContextPartCounts;
    const nextPersisted = parseContextPartCounts(raw);
    parsedContextPartCountsRaw = raw;
    parsedContextPartCounts = nextPersisted;
    parsedContextPartCountsNewest = lastMapKey(nextPersisted);
    if (!raw) {
      memoryContextPartCounts.clear();
    } else {
      for (const id of [...memoryContextPartCounts.keys()]) {
        const nextValue = nextPersisted.get(id);
        if (nextValue !== undefined && nextValue !== previousPersisted.get(id)) {
          memoryContextPartCounts.delete(id);
        }
      }
    }
  }
  return parsedContextPartCounts;
}

function knownContextPartCount(sessionId: string): number | undefined {
  if (!sessionId) return undefined;
  const storage = safeLocalStorage();
  const persisted = storage ? contextPartCountStore(storage) : null;
  return memoryContextPartCounts.get(sessionId) ?? persisted?.get(sessionId);
}

function rememberContextPartCount(sessionId: string, count: number): void {
  if (!Number.isInteger(count) || count <= 0 || !sessionId) return;
  const storage = safeLocalStorage();
  const map = storage ? contextPartCountStore(storage) : null;
  if (!storage || !map) {
    if (memoryContextPartCounts.get(sessionId) === count && lastMapKey(memoryContextPartCounts) === sessionId) {
      return;
    }
    memoryContextPartCounts.delete(sessionId);
    memoryContextPartCounts.set(sessionId, count);
    trimContextPartCounts(memoryContextPartCounts);
    return;
  }
  if (
    memoryContextPartCounts.size === 0 &&
    map.get(sessionId) === count &&
    parsedContextPartCountsNewest === sessionId
  ) {
    return;
  }
  if (
    memoryContextPartCounts.size > 0 &&
    memoryContextPartCounts.get(sessionId) === count &&
    lastMapKey(memoryContextPartCounts) === sessionId
  ) {
    return;
  }
  const next = new Map(map);
  for (const [id, pendingCount] of memoryContextPartCounts) {
    next.delete(id);
    next.set(id, pendingCount);
  }
  next.delete(sessionId);
  next.set(sessionId, count);
  trimContextPartCounts(next);
  const serialized = JSON.stringify(Object.fromEntries(next));
  if (serialized === parsedContextPartCountsRaw) {
    memoryContextPartCounts.clear();
    parsedContextPartCountsNewest = lastMapKey(parsedContextPartCounts);
    return;
  }
  try {
    storage.setItem(SESSION_RAIL_CONTEXT_PARTS_KEY, serialized);
    parsedContextPartCounts = next;
    parsedContextPartCountsRaw = serialized;
    parsedContextPartCountsStorage = storage;
    parsedContextPartCountsNewest = sessionId;
    memoryContextPartCounts.clear();
  } catch {
    memoryContextPartCounts.delete(sessionId);
    memoryContextPartCounts.set(sessionId, count);
    trimContextPartCounts(memoryContextPartCounts);
  }
}

const NOOP_CONTEXT_WARMUP_CLEANUP = (): void => {};

/** Warms `sessionId`'s context breakdown ahead of pane mount without holding a lease.
 *  Returns a cleanup that cancels the newly created warmup if it is still unowned and unadopted. */
export function warmSessionContextStatus(
  sessionId: string,
  options?: { leafId?: string; preMount?: boolean; dockOpen?: SessionDockOpen }
): () => void {
  if (!sessionId || roomIdOfSession(sessionId)) return NOOP_CONTEXT_WARMUP_CLEANUP;
  const contextShown = getSessionPanelShown() && isSessionRailSectionShown('context');
  if (isMobileDeviceSurface() || isMobileRemoteSurface() || !contextShown) {
    return NOOP_CONTEXT_WARMUP_CLEANUP;
  }
  if (!options?.preMount) {
    const leafId = options?.leafId ?? '';
    if (!isSessionRailOpen(leafId) || storedRightDockCoversSession(leafId, sessionId, options?.dockOpen)) {
      return NOOP_CONTEXT_WARMUP_CLEANUP;
    }
  }
  const lane = defaultSessionLaneStore.get(sessionId);
  if (lane) {
    const laneContext = contextMetrics(lane);
    const laneReading = laneContext.limit > 0 ? laneContext.used : undefined;
    if (laneReading !== undefined) {
      const laneRouteKey = contextRouteKey(lane.sessionProvider ?? lane.provider, lane.sessionModel ?? lane.model);
      const laneCompactEpoch = effectiveSessionCompactEpoch(sessionId, sessionCompactEpoch(sessionId));
      return prefetchContextStatus(sessionId, laneReading, {
        source: laneContext.source,
        updatedAt: laneContext.updatedAt ?? null,
        routeKey: laneRouteKey,
        compactEpoch: laneCompactEpoch,
        unleased: true,
      });
    }
  }
  return prefetchContextStatus(sessionId, undefined, { unleased: true });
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
  // Entering a null reading (compaction or route reset) fences out any prior settled
  // numeric breakdown immediately so a numeric reading arriving mid-wait before ContextSection
  // mounts cannot resurrect pre-compaction proportions.
  let hadNumericStatus = false;
  if (reading === null) {
    const existing = contextStatuses.peek(sessionId);
    if (existing && existing.reading !== null) {
      hadNumericStatus = true;
      contextStatuses.delete(sessionId);
    }
  }
  if (options?.owner) {
    const owner = options.owner;
    recordContextPrefetchOwnerReading(owner, sessionId, reading, hadNumericStatus);
    const floorGen = ownerMinGen(owner, sessionId);
    if (reading === null && floorGen > 0) {
      const detachPreBoundary = (entry: PrefetchEntry) => {
        if (entry.gen > floorGen) return;
        if (entry.ownerRefs.has(owner)) {
          entry.ownerRefs.delete(owner);
        }
        if (entry.ownerRefs.size === 0) {
          cancelPrefetchEntry(entry);
        }
      };
      for (const inflight of inFlightEntries(sessionId)) detachPreBoundary(inflight);
      for (const prefetched of prefetchedEntries(sessionId)) detachPreBoundary(prefetched);
    }
  } else if (reading === null) {
    const cancelUnleasedPreBoundary = (entry: PrefetchEntry) => {
      if (
        entryPreBoundary(entry) &&
        entry.ownerRefs.size === 0 &&
        (hadNumericStatus || entry.dispatchedReading !== undefined || entry.settled !== null)
      ) {
        cancelPrefetchEntry(entry);
      }
    };
    for (const inflight of inFlightEntries(sessionId)) cancelUnleasedPreBoundary(inflight);
    for (const prefetched of prefetchedEntries(sessionId)) cancelUnleasedPreBoundary(prefetched);
  }
  const compactEpoch = queryCompactEpoch(sessionId, options);
  const routeKey = options?.routeKey ?? '';
  const existingInFlight = findMatchingInFlight(sessionId, reading, options);
  if (existingInFlight) {
    return options?.unleased ? () => {} : leasePrefetchEntry(existingInFlight, options?.owner);
  }
  const target = queryTarget(reading, options, compactEpoch);
  const existingPrefetched = findMatchingPrefetched(sessionId, reading, options, target);
  if (existingPrefetched) {
    return options?.unleased ? () => {} : leasePrefetchEntry(existingPrefetched, options?.owner);
  }
  if (hasDrawableContextStatus(sessionId, reading, options)) {
    return () => {};
  }
  if (reading !== undefined && !(reading === null && hadNumericStatus)) {
    const minGen = ownerMinGen(options?.owner, sessionId);
    const promotable = [...inFlightEntries(sessionId)]
      .reverse()
      .find(
        (candidate) =>
          !candidate.cancelled &&
          !candidate.adopted &&
          (candidate.ownerRefs.size === 0 ||
            (options?.owner !== undefined &&
              candidate.ownerRefs.size === 1 &&
              candidate.ownerRefs.has(options.owner))) &&
          candidate.dispatchedReading === undefined &&
          !(minGen > 0 && candidate.gen <= minGen) &&
          !isBehindCompactEpoch(null, candidate.compactEpoch, compactEpoch)
      );
    if (promotable) {
      promotable.dispatchedReading = reading;
      promotable.dispatchedSource = options?.source;
      promotable.dispatchedUpdatedAt = options?.updatedAt;
      promotable.dispatchedRouteKey = routeKey;
      promotable.compactEpoch = compactEpoch;
      return options?.unleased ? () => {} : leasePrefetchEntry(promotable, options?.owner);
    }
  }
  if (typeof window.mixdogDesktop?.invokeCapability !== 'function') return () => {};
  for (const staleInFlight of inFlightEntries(sessionId)) {
    if (!staleInFlight.adopted && staleInFlight.ownerRefs.size === 0) {
      cancelPrefetchEntry(staleInFlight);
    }
  }
  const gen = nextContextStatusGen(sessionId);
  const entry: PrefetchEntry = {
    sessionId,
    gen,
    dispatchedReading: reading,
    dispatchedSource: options?.source,
    dispatchedUpdatedAt: options?.updatedAt,
    dispatchedRouteKey: routeKey,
    adoptedTarget: null,
    compactEpoch,
    request: Promise.resolve({ ok: false, value: null }),
    settled: null,
    ownerRefs: new Map(),
    consumedCount: 0,
    adopted: false,
    eligible: false,
    cancelled: false,
    waiters: new Set(),
  };
  entry.request = readContextStatus(sessionId)
    .then(
      (value): PrefetchOutcome => ({ ok: true, value }),
      (): PrefetchOutcome => ({ ok: false, value: null })
    )
    .then((outcome) => {
      if (outcome.ok && statusMatchesSession(sessionId, outcome.value)) {
        const statusCompact = statusCompactCount(outcome.value);
        const entryTarget = queryTarget(
          entry.dispatchedReading,
          {
            source: entry.dispatchedSource,
            updatedAt: entry.dispatchedUpdatedAt,
            routeKey: entry.dispatchedRouteKey,
          },
          entry.compactEpoch
        );
        if (!entry.cancelled && !entry.adopted) {
          const liveEpoch = effectiveSessionCompactEpoch(sessionId, sessionCompactEpoch(sessionId));
          if (!isBehindCompactEpoch(statusCompact, entry.compactEpoch, liveEpoch)) {
            const settleEpoch = settleCompactEpoch(statusCompact, liveEpoch);
            const settleTarget = entryTarget ? { ...entryTarget, compactEpoch: settleEpoch } : null;
            const exactForTarget =
              settleTarget === null
                ? true
                : statusMatchesTarget(sessionId, outcome.value, prefetchDispatchedMeta(entry), settleTarget);
            const info = statusMeasurementInfo(outcome.value);
            const sRoute = statusRouteKey(outcome.value);
            const settledReading = info.reading !== undefined ? info.reading : (entry.dispatchedReading ?? null);
            const settledSource = info.source ?? entry.dispatchedSource ?? 'pending';
            const settledUpdatedAt =
              info.updatedAt !== undefined ? info.updatedAt : (entry.dispatchedUpdatedAt ?? null);
            const fallbackForTarget =
              settleTarget === null
                ? true
                : statusCompatibleAsFallback(
                    sessionId,
                    outcome.value,
                    {
                      reading: settledReading,
                      routeKey: entry.dispatchedRouteKey,
                      statusRouteKey: sRoute,
                      compactEpoch: entry.compactEpoch,
                      statusCompactEpoch: statusCompact,
                    },
                    settleTarget
                  );
            if (exactForTarget || fallbackForTarget) {
              entry.eligible = exactForTarget;
              entry.settled = {
                value: outcome.value,
                reading: settledReading,
                source: settledSource,
                updatedAt: settledUpdatedAt,
                statusRouteKey: sRoute,
                statusCompactEpoch: statusCompact,
              };
              addPrefetchEntry(contextStatusPrefetched, entry);
              removePrefetchEntry(contextStatusInFlight, entry);
              recordObservedCompactEpoch(sessionId, statusCompact, true, entry, outcome.value);
              if (contextStatusPrefetched.size > 64) {
                for (const candidate of contextStatusPrefetched.keys()) {
                  if (contextStatusPrefetched.size <= 64) break;
                  if (candidate === sessionId) continue;
                  for (const evicted of prefetchedEntries(candidate)) {
                    if (evicted.ownerRefs.size === 0) cancelPrefetchEntry(evicted);
                  }
                }
              }
            } else {
              recordObservedCompactEpoch(sessionId, statusCompact, true, undefined, outcome.value);
            }
          } else {
            recordObservedCompactEpoch(sessionId, statusCompact, true, undefined, outcome.value);
          }
        } else {
          if (entry.adopted && !entry.cancelled) {
            const liveEpoch = effectiveSessionCompactEpoch(sessionId, sessionCompactEpoch(sessionId));
            const settleEpoch = settleCompactEpoch(statusCompact, liveEpoch);
            entry.eligible =
              entryTarget === null
                ? true
                : statusMatchesTarget(sessionId, outcome.value, prefetchDispatchedMeta(entry), {
                    ...entryTarget,
                    compactEpoch: settleEpoch,
                  });
          }
          recordObservedCompactEpoch(sessionId, statusCompact, true, undefined, outcome.value);
        }
      }
      return outcome;
    })
    .finally(() => {
      removePrefetchEntry(contextStatusInFlight, entry);
      drainPrefetchWaiters(entry, !entry.cancelled && entry.eligible ? 'settled' : 'cancelled');
    });
  addPrefetchEntry(contextStatusInFlight, entry);
  return options?.unleased
    ? () => {
        if (!entry.adopted && entry.ownerRefs.size === 0) cancelPrefetchEntry(entry);
      }
    : leasePrefetchEntry(entry, options?.owner);
}

/** While mounted, the session counts as shown: its compaction fence stays pinned (`isSessionFencePinned`). */
function useContextSessionPresence(sessionId: string): void {
  useEffect(() => {
    if (!sessionId) return undefined;
    activeContextSessionCounts.set(sessionId, (activeContextSessionCounts.get(sessionId) ?? 0) + 1);
    return () => {
      const next = (activeContextSessionCounts.get(sessionId) ?? 1) - 1;
      if (next <= 0) activeContextSessionCounts.delete(sessionId);
      else activeContextSessionCounts.set(sessionId, next);
    };
  }, [sessionId]);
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
  routeKey = '',
  prefetchOwner?: object
): { status: unknown; loading: boolean; incompatible: boolean; compactEpoch: number | null } {
  const compactEpoch = useEffectiveCompactEpoch(sessionId);
  const target: ContextMeasurementTarget = { reading, source, updatedAt, routeKey, compactEpoch };
  useContextSessionPresence(sessionId);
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
      incompatible?: boolean;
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
    compactEpoch: number | null;
  } | null>(null);
  const renderedPrefetchedRef = useRef(false);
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
      prev?.compactEpoch !== compactEpoch;
    const crossedNumericToNull = reading === null && prev !== null && !initialForSession && prev.reading !== null;
    lastEffectRef.current = { sessionId, open, shown, reading, source, updatedAt, routeKey, compactEpoch };
    if (!open) {
      cancelUnadoptedInFlight(sessionId);
      cancelUnownedPrefetched(sessionId);
      return undefined;
    }
    const effectEpoch = effectiveSessionCompactEpoch(sessionId, compactEpoch);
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
      if (existing && (crossedNumericToNull || existing.reading !== null)) {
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
    const ownerFloorGen = ownerMinGen(prefetchOwner, sessionId);
    const exactPrefetchedEntry = initialForSession
      ? findMatchingPrefetched(
          sessionId,
          reading,
          { source, updatedAt, routeKey, compactEpoch: effectEpoch, owner: prefetchOwner },
          targetSnapshot,
          true
        )
      : undefined;
    if (exactPrefetchedEntry?.settled) {
      const prefetched = exactPrefetchedEntry.settled;
      exactPrefetchedEntry.adopted = true;
      exactPrefetchedEntry.consumedCount += 1;
      if (exactPrefetchedEntry.dispatchedReading === undefined && exactPrefetchedEntry.adoptedTarget === null) {
        exactPrefetchedEntry.adoptedTarget = targetSnapshot;
      }
      if (exactPrefetchedEntry.consumedCount >= Math.max(1, exactPrefetchedEntry.ownerRefs.size)) {
        removePrefetchEntry(contextStatusPrefetched, exactPrefetchedEntry);
      }
      const sRoute = prefetched.statusRouteKey;
      const sCompact = prefetched.statusCompactEpoch;
      recordObservedCompactEpoch(sessionId, sCompact, true, exactPrefetchedEntry, prefetched.value);
      const existingCached = contextStatuses.peek(sessionId);
      const existingIsNewer =
        existingCached !== undefined &&
        existingCached.gen > exactPrefetchedEntry.gen &&
        !isBehindCompactEpoch(existingCached.statusCompactEpoch, existingCached.compactEpoch, effectEpoch);
      if (!existingIsNewer) {
        contextStatuses.set(sessionId, {
          value: prefetched.value,
          gen: exactPrefetchedEntry.gen,
          reading,
          source,
          updatedAt,
          routeKey,
          statusRouteKey: sRoute,
          compactEpoch: effectEpoch,
          statusCompactEpoch: sCompact,
        });
      }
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
    if (initialForSession) {
      const bestFallbackEntry = findBestPrefetchedFallback(sessionId, targetSnapshot, prefetchOwner);
      for (const entry of prefetchedEntries(sessionId)) {
        if (entry.ownerRefs.size === 0) {
          removePrefetchEntry(contextStatusPrefetched, entry);
        }
      }
      const cachedFallback = contextStatuses.peek(sessionId);
      const validCachedFallback =
        cachedFallback?.value &&
        !(ownerFloorGen > 0 && cachedFallback.gen <= ownerFloorGen) &&
        statusCompatibleAsFallback(sessionId, cachedFallback.value, cachedFallback, targetSnapshot)
          ? cachedFallback
          : null;
      const cachedBeatsPrefetched = Boolean(
        bestFallbackEntry?.settled &&
          validCachedFallback &&
          (validCachedFallback.updatedAt ?? -1) > (bestFallbackEntry.settled.updatedAt ?? -1)
      );
      if (bestFallbackEntry?.settled && !cachedBeatsPrefetched) {
        const prefetched = bestFallbackEntry.settled;
        setState({
          read: {
            sessionId,
            reading,
            source,
            updatedAt,
            routeKey,
            compactEpoch: bestFallbackEntry.compactEpoch,
            statusCompactEpoch: prefetched.statusCompactEpoch,
            status: prefetched.value,
            settled: false,
          },
          retained: {
            sessionId,
            value: prefetched.value,
            reading: prefetched.reading,
            updatedAt: prefetched.updatedAt,
            routeKey: bestFallbackEntry.dispatchedRouteKey,
            statusRouteKey: prefetched.statusRouteKey,
            compactEpoch: bestFallbackEntry.compactEpoch,
            statusCompactEpoch: prefetched.statusCompactEpoch,
          },
        });
      } else if (renderedPrefetchedRef.current) {
        renderedPrefetchedRef.current = false;
        setState((currentState) => ({ ...currentState }));
      }
    } else {
      cancelUnownedPrefetched(sessionId);
    }
    let current = true;
    const cachedNow = contextStatuses.peek(sessionId);
    const hasExactCached =
      cachedNow !== undefined &&
      !(ownerFloorGen > 0 && cachedNow.gen <= ownerFloorGen) &&
      cachedMatchesExact(cachedNow, targetSnapshot);
    const inflight =
      initialForSession && !hasExactCached
        ? findMatchingInFlight(
            sessionId,
            reading,
            { source, updatedAt, routeKey, compactEpoch: effectEpoch, owner: prefetchOwner },
            true
          )
        : undefined;
    if (inflight) {
      inflight.adopted = true;
      inflight.consumedCount += 1;
      if (inflight.dispatchedReading === undefined && inflight.adoptedTarget === null) {
        inflight.adoptedTarget = targetSnapshot;
      }
    } else {
      cancelUnadoptedInFlight(sessionId);
    }
    const liveTarget = (): ContextMeasurementTarget => ({
      ...targetSnapshot,
      compactEpoch: effectiveSessionCompactEpoch(sessionId, compactEpoch),
    });
    const fetchFresh = (): Promise<PrefetchOutcome> => {
      const freshGen = nextContextStatusGen(sessionId);
      return readContextStatus(sessionId)
        .then(
          (value): PrefetchOutcome => ({ ok: true, value }),
          (): PrefetchOutcome => ({ ok: false, value: null })
        )
        .then((outcome) => {
          if (outcome.ok && statusMatchesSession(sessionId, outcome.value)) {
            recordObservedCompactEpoch(sessionId, statusCompactCount(outcome.value), true, undefined, outcome.value);
          }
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
            contextStatuses.set(sessionId, {
              value,
              gen: freshGen,
              reading,
              source,
              updatedAt,
              routeKey,
              statusRouteKey: sRoute,
              compactEpoch: checkTarget.compactEpoch,
              statusCompactEpoch: sCompact,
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
              const replyUpdatedAt = info.updatedAt !== undefined ? info.updatedAt : null;
              const existingCached = contextStatuses.peek(sessionId);
              const existingCachedValid =
                existingCached?.value &&
                statusCompatibleAsFallback(sessionId, existingCached.value, existingCached, checkTarget)
                  ? existingCached
                  : null;
              const prefetchedBest = findBestPrefetchedFallback(sessionId, checkTarget, prefetchOwner);
              const prefetchedBestUpdatedAt = prefetchedBest?.settled?.updatedAt ?? -1;
              const existingCachedUpdatedAt = existingCachedValid?.updatedAt ?? -1;
              if (
                existingCachedUpdatedAt > (replyUpdatedAt ?? -1) &&
                existingCachedUpdatedAt >= prefetchedBestUpdatedAt
              ) {
                // Keep existing newer cached fallback.
              } else if (prefetchedBest?.settled && prefetchedBestUpdatedAt > (replyUpdatedAt ?? -1)) {
                contextStatuses.set(sessionId, {
                  value: prefetchedBest.settled.value,
                  gen: prefetchedBest.gen,
                  reading: prefetchedBest.settled.reading,
                  source: prefetchedBest.settled.source,
                  updatedAt: prefetchedBest.settled.updatedAt,
                  routeKey: prefetchedBest.dispatchedRouteKey || prefetchedBest.settled.statusRouteKey || routeKey,
                  statusRouteKey: prefetchedBest.settled.statusRouteKey,
                  compactEpoch: checkTarget.compactEpoch,
                  statusCompactEpoch: prefetchedBest.settled.statusCompactEpoch,
                });
              } else {
                contextStatuses.set(sessionId, {
                  value,
                  gen: freshGen,
                  reading: replyMeta.reading,
                  source: info.source ?? source,
                  updatedAt: replyUpdatedAt,
                  routeKey: sRoute || routeKey,
                  statusRouteKey: sRoute,
                  compactEpoch: checkTarget.compactEpoch,
                  statusCompactEpoch: sCompact,
                });
              }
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
          const sCompact = statusCompactCount(outcome.value);
          if (statusMatchesSession(sessionId, outcome.value)) {
            recordObservedCompactEpoch(sessionId, sCompact, true, inflight, outcome.value);
          }
          const checkTarget = liveTarget();
          if (statusMatchesTarget(sessionId, outcome.value, prefetchDispatchedMeta(inflight), checkTarget)) {
            if (contextStatusLatestGen.get(sessionId) === inflight.gen) {
              contextStatuses.set(sessionId, {
                value: outcome.value,
                gen: inflight.gen,
                reading,
                source,
                updatedAt,
                routeKey,
                statusRouteKey: statusRouteKey(outcome.value),
                compactEpoch: checkTarget.compactEpoch,
                statusCompactEpoch: sCompact,
              });
            }
            return outcome;
          }
          if (!current) return outcome;
          const info = statusMeasurementInfo(outcome.value);
          const outcomeMeta: DrawableContextMeta = {
            reading: info.reading !== undefined ? info.reading : (inflight.dispatchedReading ?? null),
            routeKey: inflight.dispatchedRouteKey,
            statusRouteKey: statusRouteKey(outcome.value),
            compactEpoch: inflight.compactEpoch,
            statusCompactEpoch: sCompact,
          };
          if (statusCompatibleAsFallback(sessionId, outcome.value, outcomeMeta, checkTarget)) {
            const replyUpdatedAt = info.updatedAt ?? null;
            setState((currentState) => {
              const existingRetained =
                currentState.retained?.sessionId === sessionId &&
                statusCompatibleAsFallback(sessionId, currentState.retained.value, currentState.retained, checkTarget)
                  ? currentState.retained
                  : null;
              if (existingRetained && (existingRetained.updatedAt ?? -1) > (replyUpdatedAt ?? -1)) {
                return currentState;
              }
              return {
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
                  updatedAt: replyUpdatedAt,
                  routeKey: outcomeMeta.routeKey,
                  statusRouteKey: outcomeMeta.statusRouteKey,
                  compactEpoch: outcomeMeta.compactEpoch,
                  statusCompactEpoch: outcomeMeta.statusCompactEpoch,
                },
              };
            });
          }
          return fetchFresh();
        })
      : fetchFresh();
    void request.then((outcome) => {
      if (outcome.ok && statusMatchesSession(sessionId, outcome.value)) {
        recordObservedCompactEpoch(sessionId, statusCompactCount(outcome.value), true, undefined, outcome.value);
      }
      if (!current) return;
      if (!outcome.ok) {
        const checkTarget = liveTarget();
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
      const checkTarget = liveTarget();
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
      const shownValue = usable ? value : null;
      const replyUpdatedAt = exact ? updatedAt : (info.updatedAt ?? null);
      setState((currentState) => {
        if (!exact && usable && shownValue !== null) {
          const retainedCandidate =
            currentState.retained?.sessionId === sessionId &&
            statusCompatibleAsFallback(sessionId, currentState.retained.value, currentState.retained, checkTarget)
              ? currentState.retained
              : null;
          const cachedCandidate = contextStatuses.peek(sessionId);
          const validCached =
            cachedCandidate?.value &&
            statusCompatibleAsFallback(sessionId, cachedCandidate.value, cachedCandidate, checkTarget)
              ? cachedCandidate
              : null;
          const bestExisting = newerOf<Omit<RetainedContextStatus, 'sessionId'>>(validCached, retainedCandidate);
          if (bestExisting && (bestExisting.updatedAt ?? -1) > (replyUpdatedAt ?? -1)) {
            if (!validCached || (bestExisting.updatedAt ?? -1) > (validCached.updatedAt ?? -1)) {
              contextStatuses.set(sessionId, {
                value: bestExisting.value,
                gen: contextStatusLatestGen.get(sessionId) ?? contextStatusGenSeq,
                reading: bestExisting.reading,
                source: bestExisting.reading === null ? 'pending' : 'last_api_request',
                updatedAt: bestExisting.updatedAt,
                routeKey: bestExisting.routeKey,
                statusRouteKey: bestExisting.statusRouteKey,
                compactEpoch: checkTarget.compactEpoch,
                statusCompactEpoch: bestExisting.statusCompactEpoch,
              });
            }
            return {
              read: {
                sessionId,
                reading,
                source,
                updatedAt,
                routeKey,
                compactEpoch: checkTarget.compactEpoch,
                statusCompactEpoch: bestExisting.statusCompactEpoch,
                status: bestExisting.value,
                settled: true,
              },
              retained: {
                sessionId,
                value: bestExisting.value,
                reading: bestExisting.reading,
                updatedAt: bestExisting.updatedAt,
                routeKey: bestExisting.routeKey,
                statusRouteKey: bestExisting.statusRouteKey,
                compactEpoch: checkTarget.compactEpoch,
                statusCompactEpoch: bestExisting.statusCompactEpoch,
              },
            };
          }
        }
        return {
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
            incompatible: value !== null && !usable,
          },
          retained:
            shownValue !== null
              ? {
                  sessionId,
                  value: shownValue,
                  reading: exact ? reading : replyMeta.reading,
                  updatedAt: replyUpdatedAt,
                  routeKey: exact ? routeKey : sRoute || routeKey,
                  statusRouteKey: sRoute,
                  compactEpoch: checkTarget.compactEpoch,
                  statusCompactEpoch: sCompact,
                }
              : null,
        };
      });
    });
    return () => {
      current = false;
    };
  }, [open, sessionId, reading, source, updatedAt, routeKey, compactEpoch, shown, prefetchOwner]);
  if (!shown) return { status: null, loading: false, incompatible: false, compactEpoch };
  const crossingNumericToNull =
    reading === null && lastEffectRef.current?.sessionId === sessionId && lastEffectRef.current.reading !== null;
  if (crossingNumericToNull) {
    return { status: null, loading: Boolean(open && sessionId), incompatible: false, compactEpoch };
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
    return { status: read.status ?? null, loading: false, incompatible: Boolean(read.incompatible), compactEpoch };
  }
  const renderOwnerFloorGen = ownerMinGen(prefetchOwner, sessionId);
  const initialMountRender = lastEffectRef.current?.sessionId !== sessionId;
  const matchedPrefetched = initialMountRender
    ? findMatchingPrefetched(
        sessionId,
        reading,
        { source, updatedAt, routeKey, compactEpoch, owner: prefetchOwner },
        target,
        true
      )
    : undefined;
  renderedPrefetchedRef.current = Boolean(matchedPrefetched?.settled);
  if (matchedPrefetched?.settled) {
    return { status: matchedPrefetched.settled.value ?? null, loading: false, incompatible: false, compactEpoch };
  }
  const cachedRaw = sessionId ? contextStatuses.peek(sessionId) : undefined;
  const cached =
    cachedRaw !== undefined && !(renderOwnerFloorGen > 0 && cachedRaw.gen <= renderOwnerFloorGen)
      ? cachedRaw
      : undefined;
  if (cached !== undefined && cachedMatchesExact(cached, target)) {
    return { status: cached.value ?? null, loading: false, incompatible: false, compactEpoch };
  }
  if (readMatches) {
    return { status: read.status ?? null, loading: true, incompatible: false, compactEpoch };
  }
  // While the fresh status is in flight, keep compatible proportions drawn over the new target
  // so the bar and rows do not blink with every request or across warm remounts. Incompatible
  // compaction or route boundaries draw nothing of the old window.
  if (open) {
    const retainedCandidate =
      retained?.sessionId === sessionId && statusCompatibleAsFallback(sessionId, retained.value, retained, target)
        ? retained
        : null;
    const bestPrefetchedEntry = initialMountRender
      ? findBestPrefetchedFallback(sessionId, target, prefetchOwner)
      : undefined;
    const prefetchedFallback = bestPrefetchedEntry?.settled
      ? { value: bestPrefetchedEntry.settled.value, updatedAt: bestPrefetchedEntry.settled.updatedAt }
      : null;
    const cachedCandidate =
      cached?.value && statusCompatibleAsFallback(sessionId, cached.value, cached, target) ? cached : null;
    const bestCached = newerOf<{ value: unknown; updatedAt: number | null }>(cachedCandidate, prefetchedFallback);
    const fallback = newerOf(bestCached, retainedCandidate)?.value ?? null;
    if (fallback) return { status: fallback, loading: true, incompatible: false, compactEpoch };
  }
  return { status: null, loading: Boolean(open && sessionId), incompatible: false, compactEpoch };
}

const CONTEXT_METER_HEIGHT = 14;
const CONTEXT_PART_ROW_HEIGHT = 26;

type ActiveContextFloor = {
  sessionId: string;
  routeKey: string;
  epoch: number;
  numeric: boolean;
  rows: number;
};

/** The Context category: how full the window is, as its figures, a bar of
 *  what it holds and a row for each kind, with the gauge's two actions.
 *  Absent while the session's window size is unknown. */
export function ContextSection({
  open,
  onToggle,
  snapshot,
  onViewDetails,
  prefetchOwner,
}: {
  open: boolean;
  onToggle(): void;
  snapshot: Snapshot;
  onViewDetails(): void;
  prefetchOwner?: object;
}) {
  const contextOwner = useContext(ContextPrefetchOwnerContext);
  const effectiveOwner = prefetchOwner ?? contextOwner;
  const usage = useContextUsage(snapshot);
  const sessionId = String(snapshot.sessionId || '');
  const shown = usage.limit > 0;
  const routeKey = contextRouteKey(
    snapshot.sessionProvider ?? snapshot.provider,
    snapshot.sessionModel ?? snapshot.model
  );
  const {
    status: readStatus,
    loading: statusLoading,
    incompatible: statusIncompatible,
    compactEpoch,
  } = useContextStatus(
    sessionId,
    open || usage.used === null,
    usage.used,
    shown,
    usage.source,
    usage.updatedAt,
    routeKey,
    effectiveOwner
  );
  const status = useCountedContext(sessionId, readStatus);
  const inOrder = useRowOrder(String(inspectionOf(status).revision ?? ''));
  const busy = Boolean(snapshot.busy);
  const numeric = usage.used !== null;
  const epoch = compactEpoch ?? 0;
  const turnFloorRef = useRef<ActiveContextFloor | null>(null);
  // After a compaction, until the next request, the status states what the window holds in the provider's tokens: the
  // kinds divide that figure, as they divide a reading.
  const compacted = shown && !numeric ? postCompactTokens(status) : null;
  const mix =
    shown && status
      ? contextMix(status, usage.limit, usage.used ?? compacted, isAgentSession(snapshot), numeric)
      : null;
  // A window with no reading (an agent that reports none; after a compaction, until the next request): the head
  // shows what its kinds are estimated to hold, marked as an estimate, so it and the rows under it agree.
  const estimate = !numeric && mix ? mix.held : null;
  const ranked = mix ? rankContextCategories(mix.categories) : [];
  // As the context window: a figure counted later moves no row of its reading.
  const held = inspectionOf(status).revision ? inOrder(ranked, (category) => category.key) : ranked;
  if (mix && mix.unattributed > 0)
    held.push({ key: 'used', label: t('Unattributed'), tokens: mix.unattributed, estimated: true });
  const parts = mix && (mix.categorized > 0 || mix.held === 0) ? held : [];
  const prevFloor = turnFloorRef.current;
  const inheritedFloor =
    prevFloor !== null &&
    prevFloor.sessionId === sessionId &&
    prevFloor.routeKey === routeKey &&
    prevFloor.epoch === epoch &&
    !(prevFloor.numeric && !numeric)
      ? prevFloor.rows
      : 0;
  const canHoldFloor = shown && open && Boolean(sessionId) && !statusIncompatible;
  const rows = canHoldFloor && busy ? Math.max(inheritedFloor, parts.length) : parts.length;
  useLayoutEffect(() => {
    turnFloorRef.current = canHoldFloor ? { sessionId, routeKey, epoch, numeric, rows } : null;
  }, [canHoldFloor, sessionId, routeKey, epoch, numeric, rows]);
  if (!shown) return null;
  const used = usage.used ?? estimate;
  const percent = usage.percent ?? (estimate === null ? null : (estimate / usage.limit) * 100);
  if (parts.length > 0) rememberContextPartCount(sessionId, parts.length);
  const knownParts = knownContextPartCount(sessionId);
  const loadingReserve = open && statusLoading && parts.length === 0 ? (knownParts ?? 0) : 0;
  const reservedParts = Math.max(loadingReserve, rows > parts.length ? rows : 0);
  const reservedContextHeight =
    reservedParts > 0 ? CONTEXT_METER_HEIGHT + reservedParts * CONTEXT_PART_ROW_HEIGHT : undefined;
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
          {held.length > 0 ? (
            // What the window holds, a colour for each kind, inside the held share so the slivers' least width comes out
            // of it; the track left over at the end is free space.
            <span
              className="session-rail-meter-held"
              style={{ width: `${share(held.reduce((sum, category) => sum + category.tokens, 0))}%` }}
            >
              {held.map((category) => (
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
            <span className="session-rail-num">
              {`${part.estimated && part.tokens > 0 ? '~' : ''}${compactTokens(part.tokens)}`}
            </span>
            <span className="session-rail-num session-rail-share">{`${share(part.tokens).toFixed(1)}%`}</span>
          </div>
        ))}
      </div>
    </RailSection>
  );
}

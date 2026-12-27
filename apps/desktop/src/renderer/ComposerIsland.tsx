import {
  memo,
  type ReactNode,
  type RefObject,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import type { IslandAgentRow } from './agent-activity-model';
import type { JobRow } from './background-jobs-model';
import { useMobileBack } from './mobile-back';
import {
  ComposerIslandContext,
  type ComposerIslandMode,
  type ComposerIslandTab,
  OutsideIslandContext,
  panelElement,
  pressInIsland,
  useIslandTabs,
} from './composer-island-state';
import { restOnNothing, useIslandFit, useIslandSlotPresence } from './composer-island-layout';
import { ZONES } from './composer-layout';
import { ComposerPanelFrame } from './composer-panels/host';
import { panelOf } from './composer-panels/registry';
import { useClosePanelOfHidden } from './composer-panels/trigger';
import {
  COMMAND_INPUT,
  type ComposerSurface,
  type ComposerView,
  inLine,
  QUOTA_RESUME,
} from './composer-surface-layout';
import { leaveZone, useZoneFit } from './composer-zone-fit';
import { ItemElsewhere, useComposerView, ZonePlaces } from './composer-zones';
import { t } from './i18n';
import { closeOnFramePress } from './menu-dismiss';
import { usePhoneSurfaceMarked } from './mobile-surface';
import { MxIcon } from './MxIcon';
import { isImeKey } from './question-card-keys';
import { useSurfaceActive } from './surface-activity';
import { agentsInProgress, islandAgentCounts, IslandSegLabel, jobsTabMark, StateMark } from './island-marks';
import { AgentsPanel, useAgentsUsage } from './island-agent-list';
import { ShellsPanel } from './island-shell-list';
import { dismissShellRows, useSessionJobs } from './session-jobs';
import { type ComposerIslandQuotaResume, ResumePanel, ResumeSegment } from './island-quota-resume';

/** A short notice the island shows in place of its pill, then returns.
 *  `icon`: the glyph before the text (default the check). */
export type ComposerIslandFlash = { key: string; text: string; icon?: 'check' | 'close-small' | 'clock' };

export {
  agentsHeadMark,
  agentsInProgress,
  islandAgentCounts,
  IslandSegLabel,
  jobsTabMark,
  splitCountPhrase,
  widestClocks,
} from './island-marks';
export { AgentGroupList, AgentsSummary, useAgentsUsage } from './island-agent-list';
export { ShellJobItem, shellStateWords } from './island-shell-list';
export { clearableAgents, clearFinishedAgents, dismissShellRows, useSessionJobs } from './session-jobs';
export { type ComposerIslandQuotaResume, useQuotaRemaining } from './island-quota-resume';

export { ISLAND_COLLAPSE_GRACE_MS, rememberedSlotHeight } from './composer-island-layout';

const FLASH_MS = 2_500;

/** Shows `flash` once per key for FLASH_MS. */
function useIslandFlash(flash: ComposerIslandFlash | null): ComposerIslandFlash | null {
  const [visible, setVisible] = useState<ComposerIslandFlash | null>(null);
  const shownKey = useRef('');
  useEffect(() => {
    if (!flash || flash.key === shownKey.current) return;
    shownKey.current = flash.key;
    setVisible(flash);
  }, [flash]);
  useEffect(() => {
    if (!visible) return undefined;
    const timer = window.setTimeout(() => setVisible(null), FLASH_MS);
    return () => window.clearTimeout(timer);
  }, [visible]);
  // A key not yet seen shows from its first render, so the island does not blink back to its pill for a frame.
  return flash && flash.key !== shownKey.current ? flash : visible;
}

function useIslandTabDismiss(
  expanded: ComposerIslandTab,
  setExpanded: (tab: ComposerIslandTab) => void,
  islandRef: RefObject<HTMLDivElement | null>
): void {
  const surfaceActive = useSurfaceActive();
  useEffect(() => {
    const panel = panelElement(expanded) !== '';
    if (!surfaceActive || !(panel || ['agents', 'shells', 'resume', 'branch', 'git'].includes(expanded)))
      return undefined;
    const onPointerDown = (event: PointerEvent) => {
      if (!pressInIsland(event.target, islandRef.current)) setExpanded('');
    };
    const onKeyDown = (event: KeyboardEvent) => {
      // One a menu, a palette or the draft took (use-composer-keyboard.ts) is not an element's panel's.
      if (event.key !== 'Escape' || isImeKey(event) || (panel && event.defaultPrevented)) return;
      if (panel) event.preventDefault();
      setExpanded('');
    };
    document.addEventListener('pointerdown', onPointerDown, true);
    document.addEventListener('keydown', onKeyDown);
    const stopFrames = closeOnFramePress(() => setExpanded(''));
    return () => {
      document.removeEventListener('pointerdown', onPointerDown, true);
      document.removeEventListener('keydown', onKeyDown);
      stopFrames();
    };
  }, [expanded, surfaceActive, setExpanded, islandRef]);
}

const AgentsSegment = memo(function AgentsSegment({
  agents,
  expanded,
  onToggle,
}: {
  agents: IslandAgentRow[];
  expanded: boolean;
  onToggle(tab: 'agents'): void;
}) {
  const total = agents.length;
  const { running: working } = islandAgentCounts(agents);
  const active = agentsInProgress(agents);
  const title = [
    t('Agent {{agent}}', { agent: total }),
    active === 0 ? t('Done') : '',
    working > 0 ? `${t('Island: Running')} ${working}` : '',
  ]
    .filter(Boolean)
    .join(' · ');
  return (
    <button
      type="button"
      className="composer-island-seg composer-island-seg-agents"
      data-finished={active === 0 ? 'true' : undefined}
      aria-expanded={expanded}
      title={title}
      onClick={() => onToggle('agents')}
    >
      {active > 0 ? (
        <IslandSegLabel text={t('Island: {{count}} agents', { count: active })} count={active} icon="agent" />
      ) : (
        <>
          <MxIcon name="agent" size={14} className="composer-island-seg-icon" aria-hidden="true" />
          <span className="composer-island-seg-word">{t('Agent')}</span>
        </>
      )}
      {/* The panel's own mark, so one state reads the same in the pill and the panel. */}
      {jobsTabMark('agent', agents, 0)}
    </button>
  );
});

/** The pill's shell segment counts running shells only. With only finished
 *  shells left (not yet dismissed) it reads "Shell", muted and without a
 *  number; with none it is gone. */
const ShellsSegment = memo(function ShellsSegment({
  runningCount,
  finishedCount,
  expanded,
  onToggle,
}: {
  runningCount: number;
  finishedCount: number;
  expanded: boolean;
  onToggle(tab: 'shells'): void;
}) {
  const live = runningCount > 0;
  if (!live && finishedCount === 0) return null;
  return (
    <button
      type="button"
      className="composer-island-seg composer-island-seg-shell"
      data-finished={live ? undefined : 'true'}
      aria-expanded={expanded}
      title={live ? t('Shell {{shell}}', { shell: runningCount }) : t('Shell')}
      onClick={() => onToggle('shells')}
    >
      {live ? (
        <IslandSegLabel
          text={t('Island: {{count}} shells', { count: runningCount })}
          count={runningCount}
          icon="shell-prompt"
        />
      ) : (
        <>
          <MxIcon name="shell-prompt" size={14} className="composer-island-seg-icon" aria-hidden="true" />
          <span className="composer-island-seg-word">{t('Shell')}</span>
        </>
      )}
      <StateMark working={live} />
    </button>
  );
});

/** Where the tab of a segment is drawn, whichever zone holds the segment: a pill of its own beside the one at rest. */
function createTabHost(): HTMLElement {
  const host = document.createElement('div');
  host.className = 'composer-island-pill';
  host.setAttribute('data-tab-host', '');
  return host;
}

const NO_SURFACE: ComposerSurface = {};
const OWN_ELEMENTS = ['goal', 'agents', 'shells', 'branch', 'files', 'git'] as const;
type OwnElement = (typeof OWN_ELEMENTS)[number] | typeof COMMAND_INPUT | typeof QUOTA_RESUME;
/** The island's own elements; one left undefined is another part's to draw (a new task's branch picker). */
type OwnNodes = Partial<Record<OwnElement, ReactNode>>;

/** The island's elements that the layout puts in another zone. */
function OutsideIsland({ view: { layout }, nodes }: { view: ComposerView; nodes: OwnNodes }) {
  const inIsland = ZONES.island.flatMap((place) => layout.places[place].flat());
  return OWN_ELEMENTS.map(
    (id) =>
      !inIsland.includes(id) &&
      nodes[id] && (
        <ItemElsewhere key={id} id={id}>
          <OutsideIslandContext.Provider value={true}>{nodes[id]}</OutsideIslandContext.Provider>
        </ItemElsewhere>
      )
  );
}

interface ComposerIslandProps {
  /** What decides which of the user's elements the conversation has. */
  surface?: ComposerSurface;
  /** The pane's session ('' while hidden): background jobs read its lane. */
  sessionId: string;
  /** Beside the session panel with its Shell section hidden: of the background work only the shells show, while one
   *  runs, for its Stop. What stands in the field or under it shows as ever. */
  runningShellsOnly?: boolean;
  /** The route address the island is mounted (keyed) for; its resting slot
   *  height is remembered per address. Defaults to `sessionId`. */
  routeSessionId?: string;
  /** Opens an agent's session (same action as the Agents pane rows). */
  onOpenAgentSession?(sessionId: string, title: string, ownerSessionId: string): void;
  goal?: ReactNode;
  /** The changed-files segment: opens the side dock, or where the surface has
   *  none, expands into the turn's file list like the Goal tab. */
  files?: ReactNode;
  /** The branch segment (BranchIslandSegment), first of the git group after
   *  the divider; `locked` while the session has work running (no branch or
   *  worktree switch). */
  branch?: (locked: boolean) => ReactNode;
  /** The git action (IslandGitSegment), last in the pill. */
  git?: ReactNode;
  /** A running turn or command, or queued composer input. */
  workBusy?: boolean;
  /** The live tool approval card: the island grows into it. */
  approval?: ReactNode;
  flash?: ComposerIslandFlash | null;
  /** The pill of a command that may be asking for input. */
  commandInput?: ReactNode;
  /** A waiting auto-resume: a pill segment that expands into its panel. */
  quotaResume?: ComposerIslandQuotaResume | null;
  /** The resting slot height of the island this one replaces in the same
   *  dock (a session switch). A session with no remembered height reserves
   *  it like a revisit: a first entry otherwise dropped the outgoing pill in
   *  the switch commit and reopened it once its segments had read their
   *  state, moving the composer and the end-pinned transcript down and back
   *  up. Read once, at mount. */
  carriedHeight?: number;
  /** A new non-empty key collapses an emptied slot in the same commit without
   *  the close grace or exit motion (an idle submit retiring goal chrome). */
  closeSnapKey?: string;
  /** Called in layout when `closeSnapKey` collapses a previously open slot. */
  onCloseSnap?(): void;
}

/** The single island above a session's composer; memoised by sameIslandProps. */
export const ComposerIsland = memo(function ComposerIsland({
  surface = NO_SURFACE,
  sessionId,
  routeSessionId = sessionId,
  runningShellsOnly = false,
  goal,
  files,
  branch,
  git,
  workBusy = false,
  approval,
  flash,
  commandInput,
  quotaResume,
  carriedHeight = 0,
  onOpenAgentSession,
  closeSnapKey,
  onCloseSnap,
}: ComposerIslandProps) {
  const phone = usePhoneSurfaceMarked();
  const view = useComposerView({
    ...surface,
    phone,
    commandInput: Boolean(commandInput),
    quotaResume: Boolean(quotaResume),
  });
  const [expanded, setExpanded] = useIslandTabs();
  const { snapshot, jobRows, agentRows, poolRows, shellKeys, finishedShellCount, shellCount, listedShellCount } =
    useSessionJobs(sessionId, expanded === 'agents');
  const agentsShown = (!runningShellsOnly || inLine(view, 'agents')) && agentRows.length > 0;
  // Finished shells keep the shells panel open-able until dismissed.
  const finishedShells = runningShellsOnly && !inLine(view, 'shells') ? 0 : finishedShellCount;
  const shellTotal = listedShellCount + finishedShells;
  // No branch or worktree switch while anything of the session still works.
  const locked = workBusy || shellCount > 0 || agentRows.some((row) => !row.finished);
  const [selectedShellJob, setSelectedShellJob] = useState<JobRow | null>(null);
  const shellsOpenable = shellTotal > 0 || selectedShellJob !== null;
  const toggle = useCallback(
    (tab: 'agents' | 'shells' | 'resume') => setExpanded((current) => (current === tab ? '' : tab)),
    [setExpanded]
  );
  const branchSegment = useMemo(() => branch?.(locked), [branch, locked]);
  const usageSummary = useAgentsUsage({
    sessionId,
    agentRows,
    poolRows,
    busy: Boolean(snapshot.busy),
    open: expanded === 'agents',
  });
  const islandRef = useRef<HTMLDivElement | null>(null);
  const pillRef = useRef<HTMLDivElement | null>(null);
  const slotRef = useRef<HTMLDivElement | null>(null);
  const fixed = view.look !== null;
  useIslandFit(islandRef, pillRef, fixed);
  useZoneFit(pillRef, 'island', view, !fixed, useClosePanelOfHidden());
  const [zoneTabHost] = useState(() => (typeof document === 'undefined' ? undefined : createTabHost()));
  const tabHost = fixed ? undefined : zoneTabHost;
  // A mounted island can change sides: a foldable opens, a phone's user arranges it.
  useLayoutEffect(() => {
    const island = islandRef.current;
    if (!tabHost || !island) return undefined;
    island.append(tabHost);
    return () => {
      tabHost.remove();
      leaveZone(island);
    };
  }, [tabHost]);
  const carriedHeightRef = useRef(carriedHeight);
  const routeSessionIdRef = useRef(routeSessionId);
  routeSessionIdRef.current = routeSessionId;
  useIslandSlotPresence(
    slotRef,
    islandRef,
    routeSessionIdRef,
    carriedHeightRef,
    routeSessionId,
    closeSnapKey,
    onCloseSnap,
    Boolean(approval)
  );
  // Finished background work announces nothing: a flash per job would make
  // the island pop in and out.
  const visibleFlash = useIslandFlash(flash ?? null);

  // A tab whose content went away closes; a new session starts collapsed.
  useEffect(() => {
    if (expanded === 'agents' && !agentsShown) setExpanded('');
    if (expanded === 'shells' && !shellsOpenable) setExpanded('');
    if (expanded === 'resume' && !quotaResume) setExpanded('');
  }, [expanded, quotaResume, agentsShown, shellsOpenable, setExpanded]);
  // A shell's output is open only inside the shells panel: whatever closes or leaves the panel drops it.
  useEffect(() => {
    if (expanded !== 'shells') setSelectedShellJob(null);
  }, [expanded]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: sessionId is the reset trigger
  useEffect(() => {
    setExpanded('');
  }, [sessionId, setExpanded]);
  useIslandTabDismiss(expanded, setExpanded, islandRef);

  let mode: ComposerIslandMode = 'pill';
  if (approval) mode = 'approval';
  else if (visibleFlash) mode = 'flash';
  else if (expanded) mode = 'panel';
  const resumePanel = mode === 'panel' && expanded === 'resume' && Boolean(quotaResume);
  const agentsPanel = mode === 'panel' && expanded === 'agents' && agentsShown;
  const shellsPanel = mode === 'panel' && expanded === 'shells' && shellsOpenable;
  const elementPanel = mode === 'panel' ? panelOf(panelElement(expanded)) : null;
  const ownPanel = resumePanel || agentsPanel || shellsPanel || elementPanel !== null;
  // An own tab whose content went away shows the pill already, before the effect above closes it.
  const emptied = !ownPanel && (expanded === 'resume' || expanded === 'agents' || expanded === 'shells');
  const drawn = mode === 'panel' && emptied ? 'pill' : mode;
  useMobileBack(ownPanel, () => {
    if (expanded === 'shells' && selectedShellJob) {
      setSelectedShellJob(null);
      if (shellTotal === 0) setExpanded('');
      return;
    }
    setExpanded('');
  });
  // The phone's own look has no fit of the zones to tell an empty island by.
  const overNothing = fixed && elementPanel !== null;
  useLayoutEffect(() => {
    const stage = islandRef.current?.parentElement;
    if (!overNothing || !stage || pillRef.current?.querySelector('.composer-island-seg, .session-goal-island'))
      return undefined;
    return restOnNothing(stage);
  }, [overNothing]);
  const context = useMemo(
    () => ({ expanded, mode: drawn, setExpanded, tabHost }),
    [expanded, drawn, setExpanded, tabHost]
  );
  const resumeSegment = quotaResume && (
    <ResumeSegment resume={quotaResume} expanded={expanded === 'resume'} onClick={() => toggle('resume')} />
  );
  const agentsSegment = agentsShown && (
    <AgentsSegment agents={agentRows} expanded={expanded === 'agents'} onToggle={toggle} />
  );
  const shellsSegment = (
    <ShellsSegment
      runningCount={listedShellCount}
      finishedCount={finishedShells}
      expanded={expanded === 'shells'}
      onToggle={toggle}
    />
  );
  const nodes: OwnNodes = {
    [COMMAND_INPUT]: commandInput,
    [QUOTA_RESUME]: resumeSegment,
    goal: goal ?? null,
    agents: agentsSegment,
    shells: shellsSegment,
    branch: branchSegment,
    files: files ?? null,
    git: git ?? null,
  };
  const { places } = view.layout;
  // A single capsule in the middle is the island itself; otherwise each has a frame of its own, across the composer's width.
  const spread =
    !fixed && (places['island-mid'].length > 1 || [...places['island-start'], ...places['island-end']].length > 0);

  return (
    <ComposerIslandContext.Provider value={context}>
      <div ref={slotRef} className="composer-island-slot" data-mode={mode}>
        <div className="composer-island-stage">
          <div
            ref={islandRef}
            className="composer-island"
            data-mode={mode}
            data-expanded={expanded || undefined}
            data-zone={fixed ? undefined : 'island'}
            data-spread={spread ? '' : undefined}
          >
            {approval ? <div className="composer-island-approval">{approval}</div> : null}
            {mode === 'flash' && visibleFlash ? (
              <div className="composer-island-flash" role="status" key={visibleFlash.key}>
                <MxIcon name={visibleFlash.icon ?? 'check'} size={16} />
                <span>{visibleFlash.text}</span>
              </div>
            ) : null}
            <div
              ref={pillRef}
              className="composer-island-pill"
              hidden={fixed ? mode === 'approval' || mode === 'flash' || ownPanel : drawn !== 'pill'}
            >
              {fixed ? (
                <>
                  {commandInput}
                  {resumeSegment}
                  {goal}
                  {agentsSegment}
                  {shellsSegment}
                  {/* Work (agents, shells) │ git (branch, files, git action); the
                      stylesheet shows the divider only between two groups. */}
                  <span className="composer-island-divider" aria-hidden="true" />
                  {branchSegment}
                  {files}
                  {git}
                </>
              ) : (
                <ZonePlaces zone="island" layout={view.layout} nodeOf={(id) => nodes[id as OwnElement]} />
              )}
            </div>
            {resumePanel && quotaResume ? <ResumePanel resume={quotaResume} /> : null}
            {shellsPanel && (
              <ShellsPanel
                sessionId={sessionId}
                shells={jobRows}
                selectedJob={selectedShellJob}
                onSelectJob={setSelectedShellJob}
                onClose={() => setExpanded('')}
                onDismiss={(row) => dismissShellRows(sessionId, [row], shellKeys)}
              />
            )}
            {agentsPanel && (
              <AgentsPanel
                sessionId={sessionId}
                agents={agentRows}
                usage={usageSummary}
                onClose={() => setExpanded('')}
                onOpenSession={
                  onOpenAgentSession
                    ? (agentSessionId, title, owner) => {
                        onOpenAgentSession(agentSessionId, title, owner);
                        setExpanded('');
                      }
                    : undefined
                }
              />
            )}
            {elementPanel && <ComposerPanelFrame panel={elementPanel} />}
          </div>
        </div>
      </div>
      {!fixed && <OutsideIsland view={view} nodes={nodes} />}
    </ComposerIslandContext.Provider>
  );
}, sameIslandProps);

/** The island's props are equal when everything it renders from is: the
 *  mount-only reserve (carriedHeight) is read once, at mount, so a later
 *  change of it renders nothing. */
function sameIslandProps(previous: ComposerIslandProps, next: ComposerIslandProps): boolean {
  const keys = new Set([...Object.keys(previous), ...Object.keys(next)]) as Set<keyof ComposerIslandProps>;
  for (const key of keys) {
    if (key === 'carriedHeight') continue;
    if (!Object.is(previous[key], next[key])) return false;
  }
  return true;
}

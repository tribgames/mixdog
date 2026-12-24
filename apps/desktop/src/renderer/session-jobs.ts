import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { dismissShellJobs, useDismissedShellJobs } from './background-jobs-dismissed-store';
import {
  clearableAgentNode,
  concludedAgentRows,
  dismissFinishedAgentRows,
  hostAgentListing,
  hostDismissListing,
  useVisibleAgentPool,
} from './agent-dismiss';
import type { DesktopAgentPoolRow } from '../shared/contract';
import {
  agentPoolStore,
  islandAgentRows,
  noteSessionClears,
  startAgentPool,
  type IslandAgentRow,
} from './agent-activity-model';
import {
  backgroundJobRows,
  concludedShellRows,
  listedShellKeys,
  EMPTY_SHELL_ROW_RETENTION,
  listedShellRows,
  retainVanishedShellRows,
  type JobRow,
} from './background-jobs-model';
import { islandUsageCue } from './island-session-usage';
import { jobsSlice } from './desktop-snapshot-store';
import { EMPTY_SNAPSHOT, type Snapshot } from './desktop-types';
import { defaultSessionLaneStore, useSessionLaneSelector } from './session-lane-store';
import { readDesktopStatus } from './settings/desktop-status-cache';
import { useConfirmedDesktopStatus } from './settings/use-desktop-status';

/** The session's shell rows with a job kept (as running) in the gap between
 *  the host dropping it from the running list and its finished record. */
function useShellRowsUntilFinished(sessionId: string, hostRows: JobRow[]): JobRow[] {
  const held = useRef({ sessionId, retention: EMPTY_SHELL_ROW_RETENTION });
  const [tick, setTick] = useState(0);
  // `tick` re-evaluates after the grace lapses.
  // biome-ignore lint/correctness/useExhaustiveDependencies: tick is the clock input
  const result = useMemo(() => {
    if (held.current.sessionId !== sessionId) held.current = { sessionId, retention: EMPTY_SHELL_ROW_RETENTION };
    const next = retainVanishedShellRows(held.current.retention, hostRows, Date.now());
    held.current.retention = next.retention;
    return next;
  }, [sessionId, hostRows, tick]);
  const { expiresAt } = result;
  useEffect(() => {
    if (!expiresAt) return undefined;
    const timer = setTimeout(() => setTick((value) => value + 1), Math.max(0, expiresAt - Date.now()) + 1);
    return () => clearTimeout(timer);
  }, [expiresAt]);
  return result.rows;
}

/** The rows of `rows` old enough to list, each joining the moment it is. */
function useListedShellRows(rows: JobRow[]): JobRow[] {
  const [tick, setTick] = useState(0);
  // biome-ignore lint/correctness/useExhaustiveDependencies: tick is the clock input
  const { rows: listed, nextAt } = useMemo(() => listedShellRows(rows, Date.now()), [rows, tick]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: a timer that fires a hair before nextAt waits again
  useEffect(() => {
    if (!nextAt) return undefined;
    const timer = setTimeout(() => setTick((value) => value + 1), Math.max(0, nextAt - Date.now()));
    return () => clearTimeout(timer);
  }, [nextAt, tick]);
  return listed;
}

/** The "Auto cleanup" setting as the core confirmed it; `null` until a read answers, so nothing the user chose to
 *  keep is cleared on an assumed default or on a toggle whose save has not succeeded. A host without a settings lane
 *  stores no choice: the default (on) applies. */
function useAutoCleanup(): boolean | null {
  const api = window.mixdogDesktop;
  const settings = useConfirmedDesktopStatus(api, 'settings', Boolean(api?.readSettings));
  if (!api?.readSettings) return true;
  return settings ? settings.autoCleanupFinished !== false : null;
}

/** With `enabled`, clears each finished shell and settled agent row whose result the core delivered or will never
 *  deliver, as their own dismiss does, whatever the outcome; a row whose delivery is still coming stays. */
function useAutoDismissConcluded(
  sessionId: string,
  rows: JobRow[],
  agents: IslandAgentRow[],
  shellKeys: ReadonlySet<string> | null,
  enabled: boolean
): void {
  useEffect(() => {
    if (!sessionId || !enabled) return;
    const shells = concludedShellRows(rows);
    if (shells.length > 0) dismissShellRows(sessionId, shells, shellKeys);
    const settled = concludedAgentRows(agents);
    if (settled.length > 0) clearFinishedAgents(sessionId, settled, shellKeys);
  }, [sessionId, rows, agents, shellKeys, enabled]);
}

const selectTranscriptClears = (snapshot: Snapshot | null): number => Number(snapshot?.transcriptClears) || 0;

/** A clear of the session's conversation (a reset, /clear: its history begins again) releases the places its agents and
 *  their kinds kept, so the new conversation's list stands in its own order; until then no place moves. */
function useAgentPlacesUntilClear(sessionId: string): void {
  const clears = useSessionLaneSelector(
    sessionId,
    selectTranscriptClears,
    defaultSessionLaneStore,
    Object.is,
    Boolean(sessionId)
  );
  useEffect(() => {
    if (sessionId) noteSessionClears(sessionId, clears);
  }, [sessionId, clears]);
}

const noAgentPool = () => null;

/** The session's agent rows, finished ones included (closed ones while `hideReleased` is off); polls the shared
 *  pool only while any of them is active. */
function useIslandAgentRows(
  sessionId: string,
  hideReleased: boolean,
  usageShown: boolean
): {
  agentRows: IslandAgentRow[];
  poolRows: DesktopAgentPoolRow[] | null;
} {
  const poolStore = useMemo(() => agentPoolStore(window.mixdogDesktop), []);
  // The view keeps its identity through progress the rows do not show.
  const readView = sessionId ? poolStore.getView : noAgentPool;
  const view = useSyncExternalStore(poolStore.subscribe, readView, readView);
  // The usage cue's ledger token is progress the view leaves out: it re-renders on its own.
  const readCue = () => (usageShown ? islandUsageCue(poolStore.getSnapshot(), sessionId, 0) : '');
  const cue = useSyncExternalStore(poolStore.subscribe, readCue, readCue);
  // Rows the user cleared ("Clear finished") are not listed.
  const agentRows = islandAgentRows(useVisibleAgentPool(view), sessionId, hideReleased);
  useEffect(() => {
    startAgentPool(poolStore);
  }, [poolStore]);
  // The raw rows only carry the cue: they stay the same ones until it or a listed agent changes.
  // biome-ignore lint/correctness/useExhaustiveDependencies: view and cue are the triggers
  const poolRows = useMemo(() => poolStore.getSnapshot(), [poolStore, view, cue]);
  return { agentRows, poolRows };
}

const CLEARABLE_AGENTS = new WeakMap<readonly IslandAgentRow[], DesktopAgentPoolRow[]>();

/** The finished agents "Clean up" clears: the listed rows are already the
 *  tree flattened, so each is judged on its own node. */
export function clearableAgents(agents: readonly IslandAgentRow[]): DesktopAgentPoolRow[] {
  let clearable = CLEARABLE_AGENTS.get(agents);
  if (!clearable) {
    clearable = agents.filter(({ node }) => clearableAgentNode(node)).map(({ node }) => node.agent);
    CLEARABLE_AGENTS.set(agents, clearable);
  }
  return clearable;
}

export function clearFinishedAgents(
  sessionId: string,
  agents: readonly IslandAgentRow[],
  shellKeys: ReadonlySet<string> | null
): void {
  dismissFinishedAgentRows(clearableAgents(agents), hostAgentListing(), { sessionId, keys: shellKeys });
}

/** Hides finished shell rows for good. */
export function dismissShellRows(sessionId: string, rows: readonly JobRow[], shellKeys: ReadonlySet<string> | null) {
  dismissShellJobs(
    sessionId,
    rows.map((row) => row.key),
    hostDismissListing(sessionId, shellKeys)
  );
}

type SessionJobsLane = {
  snapshot: Snapshot;
  authoritative: boolean;
};

const EMPTY_JOBS_LANE: SessionJobsLane = {
  snapshot: EMPTY_SNAPSHOT,
  authoritative: false,
};

const AUTHORITATIVE_SHELL_LANE = {};

function selectSessionJobsLane(lane: Snapshot | null): SessionJobsLane {
  if (!lane) return EMPTY_JOBS_LANE;
  return {
    snapshot: jobsSlice.select(lane),
    authoritative: lane.transcriptPreview !== true,
  };
}

function sameSessionJobsLane(left: SessionJobsLane, right: SessionJobsLane): boolean {
  return left.authoritative === right.authoritative && jobsSlice.equal(left.snapshot, right.snapshot);
}

/** A session's background work as the island lists it: its lane's jobs, the
 *  shell rows (finished ones until dismissed or auto-dismissed) and the agent
 *  rows. The island and the session panel both read it. `shellCount` is every
 *  running shell, listed yet or not: what locks a branch switch. `usageShown`:
 *  the agents' usage shows, whose cue moves with every response of theirs. */
export function useSessionJobs(sessionId: string, usageShown = true) {
  const { snapshot, authoritative } = useSessionLaneSelector(
    sessionId,
    selectSessionJobsLane,
    defaultSessionLaneStore,
    sameSessionJobsLane,
    Boolean(sessionId)
  );
  const dismissedShells = useDismissedShellJobs(sessionId);
  const hostJobRows = useMemo(() => backgroundJobRows(snapshot, dismissedShells), [snapshot, dismissedShells]);
  const allRows = useShellRowsUntilFinished(sessionId, hostJobRows);
  const jobRows = useListedShellRows(allRows);
  const autoCleanup = useAutoCleanup();
  useAgentPlacesUntilClear(sessionId);
  // Off lists closed agents too, as before automatic cleanup; unknown keeps the default's list.
  const { agentRows, poolRows } = useIslandAgentRows(sessionId, autoCleanup !== false, usageShown);
  const shellKeys = useMemo(
    () =>
      listedShellKeys(authoritative ? AUTHORITATIVE_SHELL_LANE : null, [...backgroundJobRows(snapshot), ...allRows]),
    [authoritative, snapshot, allRows]
  );
  useAutoDismissConcluded(sessionId, allRows, agentRows, shellKeys, autoCleanup === true);
  // A read that failed on a live connection is followed by no announcement: concluded work waiting on the answer
  // asks again.
  const awaitsAutoCleanup =
    autoCleanup === null && (concludedShellRows(allRows).length > 0 || concludedAgentRows(agentRows).length > 0);
  // biome-ignore lint/correctness/useExhaustiveDependencies: each change of the rows asks again while the setting is unknown
  useEffect(() => {
    if (awaitsAutoCleanup) void readDesktopStatus(window.mixdogDesktop, 'settings')?.catch(() => undefined);
  }, [awaitsAutoCleanup, allRows, agentRows]);
  const runningOf = (rows: JobRow[]) => rows.filter((row) => !row.finished).length;
  const shellCount = Math.max(Number(snapshot.shellJobs?.count) || 0, runningOf(allRows));
  const listedRunning = runningOf(jobRows);
  return {
    snapshot,
    jobRows,
    agentRows,
    poolRows,
    shellKeys,
    finishedShellCount: jobRows.length - listedRunning,
    shellCount,
    listedShellCount: shellCount - (runningOf(allRows) - listedRunning),
  };
}

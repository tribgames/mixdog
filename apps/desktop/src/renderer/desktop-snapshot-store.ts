import { useCallback, useRef, useSyncExternalStore } from 'react';
import { EMPTY_SNAPSHOT, type Snapshot, type TranscriptItem } from './desktop-types';
import { shellJobsStatusEqual } from '../shared/shell-jobs-status';
import { defaultSessionLaneStore } from './session-lane-store';

export interface DesktopSnapshotStore {
  getSnapshot(): Snapshot;
  publish(snapshot: Snapshot): void;
  subscribe(listener: () => void): () => void;
}

const URGENT_SNAPSHOT_FIELDS: ReadonlyArray<keyof Snapshot> = [
  'sessionId',
  'busy',
  'commandBusy',
  'commandStatus',
  'toolApproval',
  'queued',
  'toasts',
  'uiOpenRequest',
  'setupUiRequest',
  'setupChanged',
];

/** Command admission, retry/approval state, and route changes stay immediate;
 * transcript/timing-only publications may share the next render frame. */
export function desktopSnapshotUpdateIsUrgent(previous: Snapshot, next: Snapshot): boolean {
  if (previous === EMPTY_SNAPSHOT || next === EMPTY_SNAPSHOT) return previous !== next;
  return !snapshotFieldsEqual(previous, next, URGENT_SNAPSHOT_FIELDS);
}

export function createDesktopSnapshotStore(initial: Snapshot = EMPTY_SNAPSHOT): DesktopSnapshotStore {
  let current = initial;
  const listeners = new Set<() => void>();
  return {
    getSnapshot: () => current,
    publish(snapshot) {
      current = snapshot;
      for (const listener of listeners) listener();
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
}

const CHROME_SNAPSHOT_FIELDS: ReadonlyArray<keyof Snapshot> = [
  'sessionId',
  'currentProject',
  'project',
  'recentProjects',
  'busy',
  'commandBusy',
  'toasts',
  'uiOpenRequest',
  'setupUiRequest',
  'setupChanged',
];

const HEADER_SNAPSHOT_FIELDS: ReadonlyArray<keyof Snapshot> = [
  'sessionId',
  'provider',
  'model',
  'sessionProvider',
  'sessionModel',
  'effort',
  'busy',
  'commandBusy',
  'toolApproval',
  'thinking',
  'commandStatus',
  'contextWindow',
  'displayContextWindow',
  'contextTokens',
  'rawContextWindow',
  'usedTokens',
  'fallbackUsedTokens',
  'autoCompactTokenLimit',
  'agentWorkers',
  'agentJobs',
  'activeTools',
  'goal',
  'todo',
  'quotaResume',
];

const DOCK_SNAPSHOT_FIELDS: ReadonlyArray<keyof Snapshot> = [
  'currentProject',
  'project',
  'agentWorkers',
  'agentJobs',
  'activeTools',
];

// A mounted pane hands these views to React, not the store's publication.
// An alternate Fiber (or a callback from that render) can outlive the swap.
function snapshotView(fields: readonly string[]) {
  const views = new WeakMap<Snapshot, Snapshot>();
  return (snapshot: Snapshot): Snapshot => {
    if (snapshot === EMPTY_SNAPSHOT) return snapshot;
    let view = views.get(snapshot);
    if (!view) {
      view = {};
      for (const key of fields) if (key in snapshot) view[key] = snapshot[key];
      views.set(snapshot, view);
    }
    return view;
  };
}

// The header holds no spinner, which moves with every sample of a streaming call: the readouts that show its live
// rate read it through usePaneSpinner.
export const paneHeaderView = snapshotView([...HEADER_SNAPSHOT_FIELDS, 'shellJobs', 'stats']);

// A session's background work as the island and the session panel read it.
export const paneJobsView = paneHeaderView;

const NO_LANE = Symbol('no lane');

/** The live spinner of a session's lane, which no pane view carries: only the surfaces that show its samples subscribe
 *  to it. `fallback` stands in while the session has no lane (no id, or a snapshot held outside the store). */
export function usePaneSpinner(
  sessionId: string,
  fallback?: Snapshot['spinner'],
  isEqual: (left: Snapshot['spinner'], right: Snapshot['spinner']) => boolean = Object.is
): Snapshot['spinner'] {
  const cached = useRef<{ sessionId: string; value: Snapshot['spinner'] | typeof NO_LANE } | null>(null);
  const subscribe = useCallback(
    (listener: () => void) => (sessionId ? defaultSessionLaneStore.subscribe(sessionId, listener) : () => {}),
    [sessionId]
  );
  const read = useCallback(() => {
    const lane = sessionId ? defaultSessionLaneStore.get(sessionId) : null;
    const next = lane ? (lane.spinner ?? null) : NO_LANE;
    const previous = cached.current;
    if (
      previous?.sessionId === sessionId &&
      (previous.value === next || (previous.value !== NO_LANE && next !== NO_LANE && isEqual(previous.value, next)))
    )
      return previous.value;
    cached.current = { sessionId, value: next };
    return next;
  }, [isEqual, sessionId]);
  const spinner = useSyncExternalStore(subscribe, read, read);
  return spinner === NO_LANE ? fallback : spinner;
}

/** What the running shell call prints now ('': nothing), heard only by the call's row that shows it: the conversation is
 *  not drawn again for a line of output. */
export interface LiveShellOutput {
  get(): string;
  subscribe(listener: () => void): () => void;
}

export function shellOutputOf(snapshot: Snapshot): string {
  const tail = snapshot.progressHint?.outputTail;
  return typeof tail === 'string' ? tail : '';
}

/** The shell output of a session's lane. `fallback` stands in while the session has no lane. */
export function paneShellOutput(sessionId: string, fallback: LiveShellOutput): LiveShellOutput {
  if (!sessionId) return fallback;
  return {
    get() {
      const lane = defaultSessionLaneStore.get(sessionId);
      return lane ? shellOutputOf(lane) : fallback.get();
    },
    subscribe(listener) {
      const stops = [defaultSessionLaneStore.subscribe(sessionId, listener), fallback.subscribe(listener)];
      return () => {
        for (const stop of stops) stop();
      };
    },
  };
}

const COMPOSER_ROUTE_FIELDS = [
  'sessionId',
  'busy',
  'commandBusy',
  'workspace',
  'promptRestore',
  'pendingUndo',
  'promptHistoryList',
  'provider',
  'model',
  'accountPin',
  'sessionProvider',
  'sessionModel',
  'effort',
  'turnEffort',
  'fast',
  'fastCapable',
  'effortAuto',
  'modelParameters',
  'contextPercent',
  'contextTokens',
  'workflow',
  'orchestrationMode',
  'pendingWorkflowSwitch',
  'pendingOrchestrationModeSwitch',
];
export const paneComposerRouteView = snapshotView(COMPOSER_ROUTE_FIELDS);

const CONVERSATION_FIELDS = [
  ...COMPOSER_ROUTE_FIELDS,
  'items',
  'transcriptHasOlder',
  'transcriptHistory',
  'transcriptWindowStart',
  'transcriptHeldRecords',
  'transcriptGeneration',
  'snapshotRevision',
  'catchUpRevision',
  'replayPending',
  // A positioned window's facts (use-transcript-history.ts positionedFactsOf).
  'transcriptPositioned',
  'transcriptWindowVersion',
  'transcriptViewItems',
  'transcriptViews',
  'transcriptHistoryBefore',
  'transcriptHistoryAfter',
  'transcriptPreview',
  'transcriptTurnKeys',
  'failedTurnKeys',
  'queued',
  'turnId',
  'toolApproval',
  'toolApprovalResult',
  'shownApprovalResult',
  'toolApprovalsWaiting',
  'handoffQuestions',
  'quotaResume',
  'currentProject',
  'project',
  'cwd',
  'sessionProvider',
  'sessionModel',
  'turnEffort',
  'commandStatus',
  'thinking',
  'agentWorkers',
  'agentJobs',
  'activeTools',
];
export const paneConversationView = snapshotView([
  ...CONVERSATION_FIELDS,
  'progressHint',
  'spinner',
  'streamingTail',
  'shellJobs',
  'turnLoop',
]);

function dockToolItem(snapshot: Snapshot) {
  const items = Array.isArray(snapshot.items) ? snapshot.items : [];
  const tail = snapshot.streamingTail;
  if (tail?.kind === 'tool') return tail;
  const last = items[items.length - 1];
  return last?.kind === 'tool' ? last : null;
}

function snapshotFieldsEqual(left: Snapshot, right: Snapshot, fields: ReadonlyArray<keyof Snapshot>): boolean {
  for (const field of fields) {
    if (!Object.is(left[field], right[field])) return false;
  }
  return true;
}

const HEADER_STATS_FIELDS = [
  'currentContextTokens',
  'currentEstimatedContextTokens',
  'currentContextSource',
  'currentContextUpdatedAt',
  'costUsd',
  // The composer's usage readout: the session's cumulative cache/speed
  // totals, replaced (never mutated) on every model call.
  'usageReadout',
] as const;

function headerStatsEqual(left: Snapshot, right: Snapshot): boolean {
  if (left.stats === right.stats) return true;
  const previous = left.stats && typeof left.stats === 'object' ? left.stats : {};
  const next = right.stats && typeof right.stats === 'object' ? right.stats : {};
  return HEADER_STATS_FIELDS.every((field) => Object.is(previous[field], next[field]));
}

function dockToolSignalsEqual(left: Snapshot, right: Snapshot): boolean {
  const previous = dockToolItem(left);
  const next = dockToolItem(right);
  if (previous === next) return true;
  if (!previous || !next) return false;
  return (
    previous.id === next.id &&
    previous.name === next.name &&
    previous.count === next.count &&
    previous.completedCount === next.completedCount &&
    previous.startedAt === next.startedAt &&
    previous.completedAt === next.completedAt &&
    (previous.result != null) === (next.result != null) &&
    (previous.rawResult != null) === (next.rawResult != null) &&
    previous.status === next.status &&
    previous.isError === next.isError
  );
}

function preservesInitialBoundary(left: Snapshot, right: Snapshot): boolean {
  if (left === EMPTY_SNAPSHOT || right === EMPTY_SNAPSHOT) return left === right;
  return true;
}

// The host polls background shell counts on its own cadence and every
// publication clones the bucket, so identity comparison would repaint the
// header and dock on each tick. Compare the two values instead.
function shellJobsEqual(left: Snapshot, right: Snapshot): boolean {
  return shellJobsStatusEqual(left.shellJobs, right.shellJobs);
}

// App-owned navigation/chrome excludes transcript text and live counters. A
// streaming-tail publication can therefore update Conversation without
// invalidating the titlebar, sidebar, overlays, and workspace routing tree.
export function desktopChromeSnapshotsEqual(left: Snapshot, right: Snapshot): boolean {
  if (left === right) return true;
  if (!preservesInitialBoundary(left, right)) return false;
  return snapshotFieldsEqual(left, right, CHROME_SNAPSHOT_FIELDS);
}

function streamingTailIdentityEqual(left: Snapshot, right: Snapshot): boolean {
  const previous = left.streamingTail;
  const next = right.streamingTail;
  if (previous === next) return true;
  if (!previous || !next || previous.id == null || next.id == null) return false;
  return (
    previous.id === next.id && previous.kind === next.kind && Boolean(previous.streaming) === Boolean(next.streaming)
  );
}

// What the shell reads of the spinner: whether one is published, whether it reports activity, when that began, and the loop
// the running turn is of (transcript-status.tsx commandShowsActivity, commandActivityStartedAt; turn-loop.ts liveLoopOf). Its
// samples reach the live band through usePaneSpinner.
const SPINNER_SHELL_FIELDS = ['startedAt', 'loopStartedAt'] as const;

function spinnerShellEqual(left: Snapshot, right: Snapshot): boolean {
  const previous = left.spinner;
  const next = right.spinner;
  if (previous === next) return true;
  if (!previous || !next) return !previous === !next;
  return (
    (previous.active !== false) === (next.active !== false) &&
    SPINNER_SHELL_FIELDS.every((field) => Object.is(previous[field], next[field]))
  );
}

// The open turn loop (turn-loop.ts liveLoopOf), compared by value: a publication may carry a fresh copy of the same loop.
const TURN_LOOP_FIELDS = ['startedAt', 'turnId', 'running', 'queued', 'shells', 'reports'] as const;

function turnLoopShellEqual(left: Snapshot, right: Snapshot): boolean {
  const previous = left.turnLoop;
  const next = right.turnLoop;
  if (previous === next) return true;
  if (!previous || !next) return !previous === !next;
  return TURN_LOOP_FIELDS.every((field) => Object.is(previous[field], next[field]));
}

// The historical conversation shell needs tail presence/identity for layout,
// but token text is rendered by its own selector-driven live row.
export function desktopConversationShellSnapshotsEqual(left: Snapshot, right: Snapshot): boolean {
  if (left === right) return true;
  if (!preservesInitialBoundary(left, right)) return false;
  return (
    snapshotFieldsEqual(left, right, CONVERSATION_FIELDS) &&
    spinnerShellEqual(left, right) &&
    turnLoopShellEqual(left, right) &&
    streamingTailIdentityEqual(left, right) &&
    shellJobsEqual(left, right)
  );
}

export function desktopStreamingTailSnapshotsEqual(left: Snapshot, right: Snapshot): boolean {
  if (left === right) return true;
  if (!preservesInitialBoundary(left, right)) return false;
  return left.items === right.items && left.streamingTail === right.streamingTail && left.sessionId === right.sessionId;
}

/** What a live assistant row of `id` shows from its lane (read with `desktopStreamingTailSnapshotsEqual`): the
 *  streaming tail when it is that reply, else the lane's own copy of it; undefined when the lane holds neither. */
export function liveAssistantItem(lane: Snapshot | null | undefined, id: unknown): TranscriptItem | undefined {
  const tail = lane?.streamingTail as TranscriptItem | null | undefined;
  if (tail && tail.id === id) return tail;
  return lane?.items?.find((item) => item?.id === id) ?? undefined;
}

export function desktopHeaderSnapshotsEqual(left: Snapshot, right: Snapshot): boolean {
  if (left === right) return true;
  if (!preservesInitialBoundary(left, right)) return false;
  return (
    snapshotFieldsEqual(left, right, HEADER_SNAPSHOT_FIELDS) &&
    headerStatsEqual(left, right) &&
    shellJobsEqual(left, right)
  );
}

export const desktopJobsSnapshotsEqual = desktopHeaderSnapshotsEqual;

// What /context and the fork dialog show of their conversation: its gauge, its route, whether it is at work and how much was
// said (ContextBody.tsx, command-surface-inherit.tsx).
const COMMAND_SURFACE_FIELDS: ReadonlyArray<keyof Snapshot> = [
  'sessionId',
  'provider',
  'model',
  'effort',
  'effortAuto',
  'fast',
  'modelParameters',
  'contextPercent',
  'contextTokens',
  'contextWindow',
  'displayContextWindow',
  'autoCompactTokenLimit',
  'busy',
  'items',
];

/** The app shell holds a command surface's lane by this: the whole window is not drawn again for a streamed token. */
export function commandSurfaceSnapshotsEqual(left: Snapshot, right: Snapshot): boolean {
  if (left === right) return true;
  if (!preservesInitialBoundary(left, right)) return false;
  return snapshotFieldsEqual(left, right, COMMAND_SURFACE_FIELDS) && headerStatsEqual(left, right);
}

export function desktopDockSnapshotsEqual(left: Snapshot, right: Snapshot): boolean {
  if (left === right) return true;
  if (!preservesInitialBoundary(left, right)) return false;
  return (
    snapshotFieldsEqual(left, right, DOCK_SNAPSHOT_FIELDS) &&
    shellJobsEqual(left, right) &&
    dockToolSignalsEqual(left, right)
  );
}

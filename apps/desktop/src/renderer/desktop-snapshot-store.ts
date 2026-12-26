import { useCallback, useRef, useSyncExternalStore } from 'react';
import { EMPTY_SNAPSHOT, type Snapshot, type TranscriptItem } from './desktop-types';
import { shellJobsStatusEqual } from '../shared/shell-jobs-status';
import { liveAgentRows } from './agent-activity-model';
import { goalHasBackgroundWork } from './session-goal-presentation';
import { defaultSessionLaneStore, useSessionLaneSelector } from './session-lane-store';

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

const DOCK_SNAPSHOT_FIELDS: ReadonlyArray<keyof Snapshot> = ['currentProject', 'project'];

// A mounted pane hands these views to React, not the store's publication.
// An alternate Fiber (or a callback from that render) can outlive the swap.
function snapshotView<Source extends object = Snapshot>(
  fields: readonly string[],
  read: (snapshot: Source, key: string) => unknown = (snapshot, key) => (snapshot as Record<string, unknown>)[key]
) {
  const views = new WeakMap<Source, Snapshot>();
  return (snapshot: Source): Snapshot => {
    if ((snapshot as object) === EMPTY_SNAPSHOT) return EMPTY_SNAPSHOT;
    let view = views.get(snapshot);
    if (!view) {
      view = {};
      for (const key of fields) if (key in snapshot) view[key] = read(snapshot, key);
      views.set(snapshot, view);
    }
    return view;
  };
}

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

function shellOutputOf(snapshot: Snapshot): string {
  const tail = snapshot.progressHint?.outputTail;
  return typeof tail === 'string' ? tail : '';
}

/** The shell output of a session's lane; while it has none, what was last read of it. */
export function paneShellOutput(sessionId: string): LiveShellOutput {
  let last = '';
  return {
    get() {
      const lane = sessionId ? defaultSessionLaneStore.get(sessionId) : null;
      if (lane) last = shellOutputOf(lane);
      return last;
    },
    subscribe: (listener) => (sessionId ? defaultSessionLaneStore.subscribe(sessionId, listener) : () => {}),
  };
}

/** What each running call of a tool group shows of `output`, which names no call: what is new in it is the last running
 *  call's. The core takes the output away as a call ends, before it tells the call's result: a call keeps what it showed until
 *  it runs no more (the result, a stop) or prints again. */
export function callShellOutputs(output: LiveShellOutput) {
  /** The calls running, in order. */
  let running: readonly string[] = [];
  let heard = { text: '', call: '' };
  /** `heard` is new since the last publication began, and with the publication shown now. */
  let changed = false;
  let latest = false;
  /** By call: what it shows, and the calls that ran beside it when that was last in the output. */
  const shown = new Map<string, { text: string; beside: readonly string[] }>();
  const hear = (): void => {
    const text = output.get();
    const call = running.at(-1);
    if (text !== heard.text) {
      heard = { text, call: call ?? '' };
      changed = true;
    }
    if (text && call && heard.call === call) shown.set(call, { text, beside: running.slice(0, -1) });
  };
  return {
    /** Heard for a closed call too: what it printed is not taken for the next one's. */
    follow: () =>
      output.subscribe(() => {
        hear();
        latest = changed;
        changed = false;
      }),
    /** The calls that run now; what each of them shows. */
    run(calls: readonly string[]): ReadonlyMap<string, LiveShellOutput> {
      // The publication that starts a call can hold its first output, heard before the call is drawn.
      const last = calls.at(-1);
      const starts = last !== undefined && !running.includes(last);
      if (starts && (latest || changed) && !calls.includes(heard.call)) heard = { ...heard, call: last };
      running = calls;
      hear();
      for (const [call, { beside }] of shown) {
        // An output that went as another call ended was that call's.
        const others = !heard.text && beside.some((other) => !calls.includes(other));
        if (others || !calls.includes(call)) shown.delete(call);
      }
      const get = (call: string) => (): string => {
        hear();
        return shown.get(call)?.text ?? '';
      };
      return new Map(calls.map((call) => [call, { get: get(call), subscribe: output.subscribe }]));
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
] as const;
export const paneComposerRouteView: (view: ConversationView) => ConversationView = snapshotView(COMPOSER_ROUTE_FIELDS);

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
  'transcriptStored',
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
] as const;
// The open turn loop (turn-loop.ts liveLoopOf), compared by value: a publication may carry a fresh copy of the same loop.
const TURN_LOOP_FIELDS = ['startedAt'] as const;

type ComparedFields = {
  [Field in (typeof CONVERSATION_FIELDS)[number] | 'spinner' | 'streamingTail' | 'streamingThought']?: Snapshot[Field];
};
/** What a conversation is drawn from: the fields desktopConversationShellSnapshotsEqual compares. What else moves is heard from
 *  the lane by what shows it (session-work.ts, paneShellOutput): an interface has no index signature, so a view neither gives
 *  a field left out nor passes for a Snapshot. */
export interface ConversationView extends ComparedFields {
  turnLoop?: Pick<NonNullable<Snapshot['turnLoop']>, (typeof TURN_LOOP_FIELDS)[number]> | null;
}

export const paneConversationView: (lane: Snapshot) => ConversationView = snapshotView(
  [...CONVERSATION_FIELDS, 'spinner', 'streamingTail', 'streamingThought', 'turnLoop'],
  (lane, key) =>
    key === 'turnLoop' && lane.turnLoop
      ? Object.fromEntries(TURN_LOOP_FIELDS.map((field) => [field, lane.turnLoop?.[field]]))
      : lane[key]
);

export type SessionWorkFacts = Pick<Snapshot, 'agentWorkers' | 'agentJobs' | 'shellJobs' | 'turnLoop'>;
export const sessionWorkFacts: (lane: Snapshot) => SessionWorkFacts = snapshotView([
  'agentWorkers',
  'agentJobs',
  'shellJobs',
  'turnLoop',
]);

function snapshotFieldsEqual(left: Snapshot, right: Snapshot, fields: ReadonlyArray<keyof Snapshot>): boolean {
  for (const field of fields) {
    if (!Object.is(left[field], right[field])) return false;
  }
  return true;
}

const CONTEXT_STATS_FIELDS = [
  'currentContextTokens',
  'currentEstimatedContextTokens',
  'currentContextSource',
  'currentContextUpdatedAt',
] as const;
// The session's cumulative cache/speed totals, replaced (never mutated) on every model call.
const USAGE_STATS_FIELDS = ['usageReadout'] as const;

function statsEqual(left: Snapshot, right: Snapshot, fields: readonly string[]): boolean {
  if (left.stats === right.stats) return true;
  const previous = left.stats && typeof left.stats === 'object' ? left.stats : {};
  const next = right.stats && typeof right.stats === 'object' ? right.stats : {};
  return fields.every((field) => Object.is(previous[field], next[field]));
}

function preservesInitialBoundary(left: Snapshot, right: Snapshot): boolean {
  if (left === EMPTY_SNAPSHOT || right === EMPTY_SNAPSHOT) return left === right;
  return true;
}

// The host polls background shell counts on its own cadence and every
// publication clones the bucket, so identity comparison would repaint what
// shows them on each tick. Compare the two values instead.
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

function turnLoopShellEqual(left: Snapshot, right: Snapshot): boolean {
  const previous = left.turnLoop;
  const next = right.turnLoop;
  if (previous === next) return true;
  if (!previous || !next) return !previous === !next;
  return TURN_LOOP_FIELDS.every((field) => Object.is(previous[field], next[field]));
}

// The historical conversation shell needs tail presence/identity for layout,
// but token text is rendered by its own selector-driven live row, and a thought's words by the line and the group
// that show it.
export function desktopConversationShellSnapshotsEqual(left: Snapshot, right: Snapshot): boolean {
  if (left === right) return true;
  if (!preservesInitialBoundary(left, right)) return false;
  return (
    snapshotFieldsEqual(left, right, CONVERSATION_FIELDS) &&
    spinnerShellEqual(left, right) &&
    turnLoopShellEqual(left, right) &&
    streamingTailIdentityEqual(left, right) &&
    left.streamingThought?.id === right.streamingThought?.id
  );
}

/** Whether two lanes show the same rows: the shell's equality, and the text of the tail and of the thought under way. */
export function conversationRowsEqual(left: Snapshot | null, right: Snapshot | null): boolean {
  if (left === right) return true;
  if (!left || !right) return false;
  return (
    desktopConversationShellSnapshotsEqual(left, right) &&
    left.streamingTail === right.streamingTail &&
    left.streamingThought?.text === right.streamingThought?.text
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

/** What one readout beside the conversation (the island's segments, the composer's gauge and usage, the session panel's
 *  sections) shows of a session: its view of the lane, and whether two views show the same. Each hears its own, so a
 *  change draws only the readouts that show it. */
export interface PaneSlice {
  select(lane: Snapshot | null): Snapshot;
  equal(left: Snapshot, right: Snapshot): boolean;
}

/** `compared`: the fields two views are told apart by as they are; `carried`: those `same` compares its own way. */
function paneSlice(
  compared: ReadonlyArray<keyof Snapshot>,
  carried: ReadonlyArray<keyof Snapshot> = [],
  same: (left: Snapshot, right: Snapshot) => boolean = () => true
): PaneSlice {
  const view = snapshotView([...compared, ...carried] as string[]);
  return {
    select: (lane) => (lane ? view(lane) : EMPTY_SNAPSHOT),
    equal: (left, right) =>
      left === right ||
      (preservesInitialBoundary(left, right) && snapshotFieldsEqual(left, right, compared) && same(left, right)),
  };
}

const agentsWorking = new WeakMap<object, { jobs: unknown; working: boolean }>();

/** Whether any agent of the session is at work: worked out once for its rows, however many lane updates carry them. */
export function sessionAgentsWorking({ agentWorkers, agentJobs }: Snapshot): boolean {
  const rows = agentWorkers ?? agentJobs;
  if (!rows) return false;
  const known = agentsWorking.get(rows);
  if (known && known.jobs === agentJobs) return known.working;
  const working = liveAgentRows({ agentWorkers, agentJobs }).some((agent) => !agent.queued);
  agentsWorking.set(rows, { jobs: agentJobs, working });
  return working;
}

/** A goal shows whether anything works for it, never which agents or shell jobs or how many. */
const goalWorkEqual = (left: Snapshot, right: Snapshot): boolean =>
  goalHasBackgroundWork(left, sessionAgentsWorking(left)) === goalHasBackgroundWork(right, sessionAgentsWorking(right));

const GOAL_FIELDS: ReadonlyArray<keyof Snapshot> = ['sessionId', 'goal', 'busy', 'commandBusy', 'toolApproval'];
const GOAL_WORK_FIELDS: ReadonlyArray<keyof Snapshot> = ['agentWorkers', 'agentJobs', 'shellJobs'];
export const goalSlice = paneSlice(GOAL_FIELDS, GOAL_WORK_FIELDS, goalWorkEqual);
export const todoSlice = paneSlice(['sessionId', 'todo']);
/** The island's Goal segment holds the plan too. */
export const goalIslandSlice = paneSlice([...GOAL_FIELDS, 'todo'], GOAL_WORK_FIELDS, goalWorkEqual);
export const contextSlice = paneSlice(
  [
    'sessionId',
    'provider',
    'model',
    'sessionProvider',
    'sessionModel',
    'busy',
    'commandBusy',
    'contextWindow',
    'displayContextWindow',
    'contextTokens',
    'rawContextWindow',
    'usedTokens',
    'fallbackUsedTokens',
    'autoCompactTokenLimit',
  ],
  ['stats'],
  (left, right) => statsEqual(left, right, CONTEXT_STATS_FIELDS)
);
export const usageSlice = paneSlice(['sessionId', 'busy', 'commandBusy'], ['stats'], (left, right) =>
  statsEqual(left, right, USAGE_STATS_FIELDS)
);
export const jobsSlice = paneSlice(['sessionId', 'busy'], ['shellJobs'], shellJobsEqual);

/** `slice` of the session's lane, heard by the caller alone; the empty snapshot while it has none. */
export function usePaneSlice(sessionId: string, slice: PaneSlice): Snapshot {
  return useSessionLaneSelector(sessionId, slice.select, defaultSessionLaneStore, slice.equal, Boolean(sessionId));
}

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
  return (
    snapshotFieldsEqual(left, right, COMMAND_SURFACE_FIELDS) &&
    statsEqual(left, right, [...CONTEXT_STATS_FIELDS, ...USAGE_STATS_FIELDS])
  );
}

export function desktopDockSnapshotsEqual(left: Snapshot, right: Snapshot): boolean {
  if (left === right) return true;
  if (!preservesInitialBoundary(left, right)) return false;
  return snapshotFieldsEqual(left, right, DOCK_SNAPSHOT_FIELDS);
}

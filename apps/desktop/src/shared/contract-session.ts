// Session state, transcript, agent pool, goal, model and prompt types.
import type {
  PendingUndoPhase,
  PendingUndoState,
  ThreadDamage,
  ThreadRepairResponse,
  ThreadUndoPreviewResponse,
  ThreadUndoResponse,
  TurnReviewErrorCode,
  UndoAbandonReason,
  UndoAttentionJob,
  UndoAttentionReason,
  UndoChoiceAvailability,
  UndoChoiceReason,
  UndoCutPosition,
  UndoErrorCode,
  UndoFileReason,
  UndoIneligibleCode,
  UndoFileState,
  UndoLimitation,
  UndoMode,
  UndoNotCoveredScope,
  UndoOutcome,
  UndoPromptOffer,
  UndoRefusal,
  UndoStoppedWork,
  UndoStoppedWorkItem,
  UndoTurnFile,
  UndoTurnFiles,
} from '../../../../packages/protocol/src/index.ts';
import type { DesktopNewTaskWorktree, DesktopSessionWorkspace } from './contract-worktree';

/** How the last tool approval ended: answered from `device`, or with no device
 *  — `expired` (a real timeout), `withdrawn` (its copy was taken away unanswered)
 *  or `interrupted` (Stop / turn abort). */
export interface ToolApprovalResult {
  id: string;
  approved: boolean;
  device: string;
  at: number;
  expired?: boolean;
  withdrawn?: boolean;
  interrupted?: boolean;
  /** ask_user answers, aligned by index with the questions; null = unanswered. */
  answers?: Array<{ selected: string[]; text?: string } | null>;
  /** ask_user: the composer message that answered the question. */
  reply?: string;
}

export type DesktopUpdaterState =
  | { status: 'disabled' | 'idle' | 'checking' | 'up-to-date' }
  | {
      status: 'downloading' | 'ready' | 'installing';
      version: string;
      percent?: number;
      /** `ready` after an install was held back: agent tasks running (null = unknown). */
      busyTasks?: number | null;
    }
  | { status: 'error'; message: string };

export interface DesktopActivityState extends Readonly<Record<string, unknown>> {
  active?: boolean;
  mode?: string;
  verb?: string;
  startedAt?: number;
  /** The core accepted a stop of the running turn; set until the turn's end takes the activity away. */
  stopping?: boolean;
}

export interface DesktopTranscriptItem extends Readonly<Record<string, unknown>> {
  id?: string | number;
  kind?: string;
  status?: string;
  label?: string;
  detail?: string;
  code?: string;
  params?: Readonly<Record<string, string>>;
  at?: number;
  model?: string;
  /** Actual route ID; model remains the human-readable transcript label. */
  modelId?: string;
  provider?: string;
  agent?: string;
  /** Device that submitted this prompt (user rows only). */
  device?: string;
  /** The turn's change-record key (the outer prompt id) on `user` and
   *  `turndone` rows: what getTurnChanges/revertTurnChanges address. */
  checkpointId?: string;
  /** Skills this prompt explicitly loaded (`Skill:` header or inline `$name`),
   *  in selection order; `user` rows only, absent when none loaded. */
  appliedSkills?: readonly string[];
}

export interface DesktopAgentWorker extends Readonly<Record<string, unknown>> {
  tag?: string;
  agent?: string;
  name?: string;
  provider?: string;
  model?: string;
  effort?: string;
  fast?: boolean;
  /** Explicit per-route Auto reasoning choice (`true` = Auto, `false` = manual level). */
  effortAuto?: boolean;
  status?: string;
  stage?: string;
  startedAt?: number | string;
  startTime?: number | string;
  createdAt?: number | string;
}

export interface DesktopAgentJob extends Readonly<Record<string, unknown>> {
  tag?: string;
  agent?: string;
  type?: string;
  provider?: string;
  model?: string;
  effort?: string;
  fast?: boolean;
  effortAuto?: boolean;
  task_id?: string;
  taskId?: string;
  status?: string;
  stage?: string;
  startedAt?: number | string;
}

/** Best message-content hit of one session, strongest first. */
export interface DesktopSessionContentMatch {
  sessionId: string;
  snippet: string;
  rank: number;
  /** Where the hit's record stands in the session's history; absent for a row indexed before positions were stored. */
  position?: string;
}

/** Where the reader of a positioned transcript is, as the window the core holds follows it (protocol-client `TranscriptMove`):
 *  on the live tail, reading the rows `first`..`last` (the ids of the first and last transcript items in its view; `end`:
 *  the view follows the end), or opening the transcript at a record. `reader`: the pane that moves; the window is one
 *  for every pane of the session, and one pane's move keeps the stretch another stands in. */
export type DesktopTranscriptMove =
  | { readonly kind: 'follow'; readonly reader?: string }
  | {
      readonly kind: 'read';
      readonly first: string;
      readonly last: string;
      readonly end?: boolean;
      readonly older?: boolean;
      readonly reader?: string;
    }
  | { readonly kind: 'at'; readonly position: string; readonly reader?: string };

/** A prompt the session can be rewound to (`thread/rewindTargets/list`): `position` is what the rewind names. */
export interface DesktopRewindTarget {
  position: string;
  text: string;
}

export type DesktopUndoMode = UndoMode;
export type DesktopUndoFileState = UndoFileState;
export type DesktopUndoFileReason = UndoFileReason;
export type DesktopUndoTurnFile = UndoTurnFile;
export type DesktopUndoTurnFiles = UndoTurnFiles;
export type DesktopUndoStoppedWorkItem = UndoStoppedWorkItem;
export type DesktopUndoStoppedWork = UndoStoppedWork;
export type DesktopUndoLimitation = UndoLimitation;
export type DesktopUndoNotCoveredScope = UndoNotCoveredScope;
export type DesktopUndoChoiceReason = UndoChoiceReason;
export type DesktopUndoChoiceAvailability = UndoChoiceAvailability;
export type DesktopUndoPreview = ThreadUndoPreviewResponse;
export type DesktopUndoOutcome = UndoOutcome;
export type DesktopUndoAbandonReason = UndoAbandonReason;
export type DesktopUndoAttentionReason = UndoAttentionReason;
export type DesktopUndoAttentionJob = UndoAttentionJob;
export type DesktopUndoRefusal = UndoRefusal;
export type DesktopUndoCutPosition = UndoCutPosition;
export type DesktopUndoErrorCode = UndoErrorCode;
export type DesktopUndoIneligibleCode = UndoIneligibleCode;
/** A refused undo request's closed cause, as the rejected Error's `detail`. */
export type DesktopUndoErrorDetail =
  { kind: 'undoError'; reason: UndoErrorCode } | { kind: 'undoIneligible'; reason: UndoIneligibleCode };
/** Why the runtime refused a turn's undo or reapply (`turnReviewRefused`); a refusal's error carries it as its `code`. */
export type DesktopTurnReviewErrorCode = TurnReviewErrorCode;
export type DesktopUndoPromptOffer = UndoPromptOffer;
export type DesktopInheritOptions = { compact?: boolean; beforePosition?: string; throughPosition?: string };
/** A new session a conversation was carried into; `restoredPrompt` is the message it was forked ahead of, as the composer
 *  restores one. */
export type DesktopInheritResult = {
  sessionId: string;
  snapshot: SessionSnapshot | null;
  restoredPrompt?: Record<string, unknown>;
};
export type DesktopUndoResult = ThreadUndoResponse;
export type DesktopPendingUndoPhase = PendingUndoPhase;
export type DesktopPendingUndoState = PendingUndoState;
export type DesktopThreadDamage = ThreadDamage;
export type DesktopThreadRepairResult = ThreadRepairResponse;

/** Files changed by hand after their turn that an undo restores anyway, each named: one changed later is never taken. */
export type DesktopUndoForce = { forcePaths?: string[] };

/** A fresh undo names what its preview showed; a retry of a pending one names only its operation. */
export type DesktopUndoRequest =
  | ({ position: string; previewToken: string; mode: DesktopUndoMode; opId?: string } & DesktopUndoForce)
  | { opId: string; position?: undefined; previewToken?: undefined; mode?: undefined };

/** `thread/undo` params for a request: a retry sends only its thread and operation. */
export function undoParams(threadId: string, request: DesktopUndoRequest): Record<string, string | string[]> {
  if (request.position === undefined) return { threadId, opId: request.opId };
  return {
    threadId,
    position: request.position,
    previewToken: request.previewToken,
    mode: request.mode,
    ...(request.opId ? { opId: request.opId } : {}),
    ...(request.forcePaths?.length ? { forcePaths: request.forcePaths } : {}),
  };
}

/** One active row from the merged child/Lead lifecycle pools. */
export interface DesktopAgentPoolRow extends Readonly<Record<string, unknown>> {
  tag: string;
  sessionId: string;
  ownerSessionId: string | null;
  /** Immediate spawn parent. Equals `ownerSessionId` for a first-generation
   *  child; a nested descendant points at the agent session that spawned it,
   *  which is how the Agent window reconstructs the Parent–Child hierarchy. */
  parentSessionId?: string | null;
  title?: string | null;
  agent: string | null;
  provider: string | null;
  model: string | null;
  effort?: string | null;
  fast?: boolean | null;
  /** These route fields describe a request of the current turn, not its saved configuration. */
  routeObserved?: boolean;
  /** The account the saved route is pinned to, while the row shows that route. */
  account?: string | null;
  /** Explicit per-route Auto reasoning; for an observed request, only present if its configuration is known. */
  effortAuto?: boolean | null;
  status: string;
  stage: string;
  /** Why a `failed` row failed: `process-restart` (the process running the
   *  turn went away) or `stalled` (the progress watchdog stopped it); absent
   *  for any other failure and for every row that did not fail. */
  failureReason?: string | null;
  /** Set when the owner closed this agent (the agent tool's `close`); its
   *  status is unchanged. Absent once the agent is reused or is working. */
  released?: boolean;
  /** While the turn runs: the last moment it made progress the stall
   *  watchdog counts (epoch ms), the runtime stage it is in, the tool it runs
   *  (`tool_running`), and that agent's watchdog warn point (ms without
   *  progress). Absent on a row that is not running. */
  progressAt?: number | null;
  progressStage?: string | null;
  progressTool?: string | null;
  stallWarnMs?: number | null;
  startedAt: number | string | null;
  turnStartedAt: number | string | null;
  createdAt: number | string | null;
  updatedAt: number | string | null;
  idleSince?: number | string | null;
  /** The settle identity the core fixed and stored for this child's settled outcome; it never changes for that
   *  outcome. Null while the row works or is not settled; a Lead row carries none. */
  settledAt?: number | string | null;
  /** The core delivered this settled outcome's result to the conversation. */
  delivered?: true;
  /** No completion notice for this settled outcome is pending, and none will ever be sent. */
  undeliverable?: true;
  reapAt?: number | string | null;
  cwd: string | null;
  clientHostPid: number | null;
  taskId: string | null;
  /** Cumulative token usage over the agent session's turns so far; null when unknown. */
  usage?: DesktopAgentPoolUsage | null;
  /** Cumulative tool calls the agent session has made; null when unknown. */
  toolCalls?: number | null;
  /** The agent's own step list: finished of counted steps, and the step in hand. */
  todo?: { completed: number; total: number; current?: string } | null;
  /** The usage-ledger token of the row's group (its Lead and the agents under
   *  it): moves exactly when a ledger figure for the group can have changed.
   *  Every row of a group carries the same value. */
  ledgerToken?: string;
}

export interface DesktopAgentPoolUsage {
  inputTokens: number;
  outputTokens: number;
  totalTokens: number;
}

export interface DesktopActiveToolState {
  count: number;
  startedAt: number;
}

export interface DesktopShellJobsState {
  count: number;
  elapsedLabel: string;
  jobs?: DesktopShellJobRow[];
  /** Recently finished background jobs of this session (rows carry status,
   *  exitCode and finishedAt); never part of `count`. */
  finished?: readonly DesktopShellJobRow[];
}

export interface DesktopShellJobRow extends Readonly<Record<string, unknown>> {
  taskId: string;
  /** The session whose command it is, in `hostShellJobs`; an older core names none. */
  threadId?: string;
  command: string;
  /** What the core names the command by on its row (`row_label`). */
  label?: string;
  cwd: string;
  startedAt: number | string | null;
  /** The command's result is reported, but its processes are not confirmed
   *  gone: the workspace stays held until they are, or until the user
   *  releases it explicitly (releaseShellJob). */
  terminationUnconfirmed?: boolean;
}

export interface DesktopWorkflowState extends Readonly<Record<string, unknown>> {
  id?: string;
  name?: string;
}
export type DesktopOrchestrationMode = 'none' | 'focused' | 'balanced' | 'swarm';

export interface DesktopQuotaResume {
  state: 'waiting';
  turnKey: string;
  provider: string;
  model: string;
  /** Epoch ms the provider's quota resets. */
  resetAt: number;
  attempts: number;
}

export interface DesktopTodoTask extends Readonly<Record<string, unknown>> {
  content: string;
  status: 'pending' | 'in_progress' | 'completed' | 'abandoned';
  note?: string;
}

/** The session's step list; null when empty. */
export interface DesktopTodoState extends Readonly<Record<string, unknown>> {
  phases: { name: string; tasks: DesktopTodoTask[] }[];
  completed: number;
  abandoned: number;
  total: number;
}

export interface DesktopGoalState extends Readonly<Record<string, unknown>> {
  id?: string;
  sessionId?: string;
  objective?: string;
  title?: string;
  status?: 'active' | 'paused' | 'blocked' | 'usage_limited' | 'duration_reached' | 'complete';
  turnCount?: number;
  blocker?: string;
  timeLimitMs?: number;
  timeUsedMs?: number;
  remainingMs?: number | null;
  deadlineAt?: number | null;
  snapshotAt?: number;
  createdAt?: number;
  updatedAt?: number;
  lastStartedAt?: number | null;
  completedAt?: number | null;
}

/** Streamed text beyond the line-gated tail: `text` continues the tail whose
 *  text is `from` characters long. Before the row's first completed line
 *  there is no tail; `from` is 0 and `tail` carries the row identity. */
export interface DesktopStreamingPartial extends Readonly<Record<string, unknown>> {
  id: string | number;
  from: number;
  text: string;
  tail?: DesktopTranscriptItem;
}

export interface DesktopSessionState extends Readonly<Record<string, unknown>> {
  items?: DesktopTranscriptItem[];
  /** `items` is a tail window and older history can be paged in; absent on a
   *  whole-transcript (legacy) body. */
  transcriptHasOlder?: boolean;
  /** What the core holds above the tail window: 'held', the thread's start is inside it; 'older', older items exist. A host
   *  that states it never leaves the question to the absence of `transcriptHasOlder`. */
  transcriptHistory?: 'held' | 'older';
  /** The id of the oldest core item the tail window holds: a page of older history has made progress only when that start
   *  moved (rows are no measure: a run of tool calls folds to one card). */
  transcriptWindowStart?: string;
  /** The stored records a positioned window holds, whatever rows they draw (a tail of waits draws none). */
  transcriptHeldRecords?: number;
  /** The history resets (a rewind, a clear) the window has taken: after one it is another window, wherever it begins. */
  transcriptGeneration?: number;
  /** The clears among those resets: each began the conversation again. */
  transcriptClears?: number;
  /** Monotonic authoritative sync revision: advances on a fresh `thread/snapshot`
   *  replacement or reconnect replay completion, never on ordinary streaming frames. */
  snapshotRevision?: number;
  /** True on intermediate phone reconnect replay frames before `replayComplete`. */
  replayPending?: true;
  streamingTail?: DesktopTranscriptItem | null;
  /** The live row's unfinished line, which the line-gated `streamingTail`
   *  holds back (see shared/streaming-partial.ts). Terminal clients drop it;
   *  a client that predates it simply paints the line-gated tail. */
  streamingPartial?: DesktopStreamingPartial | null;
  queued?: unknown[];
  busy?: boolean;
  commandBusy?: boolean;
  thinking?: unknown;
  spinner?: DesktopActivityState | null;
  commandStatus?: DesktopActivityState | null;
  goal?: DesktopGoalState | null;
  todo?: DesktopTodoState | null;
  /** A quota-stopped turn waiting to resume itself at the provider's reset. */
  quotaResume?: DesktopQuotaResume | null;
  progressHint?: {
    text?: string;
    tone?: string;
    percent?: number;
    processHandle?: string;
    outputTail?: string;
  } | null;
  /** The session object's own route (may differ from provider/model after a route change). */
  sessionProvider?: string | null;
  sessionModel?: string | null;
  fast?: boolean;
  fastCapable?: boolean;
  /** Explicit per-route Auto reasoning choice (`true` = Auto, `false` = manual level). */
  effortAuto?: boolean;
  modelParameters?: Readonly<Record<string, string>>;
  contextPercent?: number;
  /** Exact context window in force (only when it is a non-default value). */
  contextTokens?: number;
  contextDefaultPercent?: number;
  selectedContextWindow?: number;
  desktopSessionTitle?: string;
  agentWorkers?: DesktopAgentWorker[];
  agentJobs?: DesktopAgentJob[];
  activeTools?: {
    explore?: DesktopActiveToolState;
    web_search?: DesktopActiveToolState;
    shell?: DesktopActiveToolState;
    agent?: DesktopActiveToolState;
  } | null;
  shellJobs?: DesktopShellJobsState;
  /** Host-wide background shell totals. `shellJobs` above is the
   *  pane's OWN session bucket and must stay that way. */
  hostShellJobs?: DesktopShellJobsState;
  workflow?: DesktopWorkflowState | null;
  orchestrationMode?: DesktopOrchestrationMode;
  /** A workflow / orchestration mode chosen while a turn ran: `workflow` and
   *  `orchestrationMode` above already show it; it applies from the next turn. */
  pendingWorkflowSwitch?: boolean;
  pendingOrchestrationModeSwitch?: boolean;
  remoteEnabled?: boolean;
  /** How the last tool approval ended and from which device. */
  toolApprovalResult?: ToolApprovalResult | null;
  /** How the last card this chat showed for another session's request ended (a sub-agent's, a room member's): that
   *  session's `toolApprovalResult` for it. */
  shownApprovalResult?: ToolApprovalResult | null;
  /** Approvals waiting behind the shown `toolApproval` (the dock's "1/N"). */
  toolApprovalsWaiting?: number;
  /** The pending ask_user questions of sessions this chat handed work to,
   *  shown at their hand-off lines (tui/session/tool-approval.mjs). */
  handoffQuestions?: Record<string, unknown>[];
  /** A prompt cancelled from another device, to be handed back to the device
   *  that sent it (`ids` are that device's submission ids). */
  promptRestore?: { id: string; ids: string[]; text: string; device: string; at: number } | null;
  /** In-flight or settled undo operation state and receipt (`thread/pendingUndo/updated`). */
  pendingUndo?: DesktopPendingUndoState | null;
  /** What an undo preview's token covers on the thread, as one opaque value (`thread/undoScope/updated`): a preview taken
   *  under another value is stale. */
  undoScope?: string;
  /** The stored conversation is damaged and takes no message (`thread/damage/updated`); absent on a healthy one. */
  damage?: DesktopThreadDamage | null;
  providerAccountChange?: { provider: string; accountId: string; at: number };
  /** The Lead's live workspace: execution root (`cwd`), worktree binding and
   *  revision. Null while the session never left its project folder. */
  workspace?: DesktopSessionWorkspace | null;
}

// These are the session runtime's real activity/completion fields, not a parallel
// desktop status model. In particular, `thinking`/spinner modes describe live
// work while statusdone/turndone items retain the core completion outcome.
export type SessionSnapshot = Readonly<DesktopSessionState> | null;

/** One split-pane live-lane publication after preload reconstruction: a
 *  pooled session's own full snapshot, keyed by sessionId. */
export type DesktopSessionStateUpdate = {
  sessionId: string;
  snapshot: SessionSnapshot;
  /** Diagnostic correlation only; never participates in snapshot identity. */
  readTraceId?: string;
  /** Publication boundary this frame came from. "live" is an owner
   *  publication; "replay" is a re-emitted retained/durable projection. */
  frameSource: DesktopSessionFrameSource;
  /** Authoritative transcript CONTENT generation for this session — NOT an
   *  arrival counter. It advances only when an owner publication (or a
   *  non-regressing durable read) projects different transcript content, and
   *  a replay re-carries the revision of the frame it was derived from, so a
   *  stale disk projection delivered late can never claim to be newer. */
  contentRevision?: number;
  /** Why this frame carried a NULL snapshot. Only 'gone' is a real teardown;
   *  'unloaded' (idle session reclaimed) and 'disconnected' (daemon transport
   *  dropped) leave the transcript on disk, so a cached lane must survive them. */
  laneEnd?: DesktopSessionLaneEnd;
  /** The session feed position the published state is current at: what the lane has folded, every notification counted (those
   *  that schedule no frame too). A live publication of a followed thread carries it, so a call's preview ends exactly when
   *  the state its mutation produced is shown. */
  streamPosition?: DesktopStreamPosition;
};

/** A position in one session's ordered feed (the protocol client's `StreamPosition`): its subscription epoch, that epoch's
 *  order among the epochs this window received, and the notification seq within it. */
export type DesktopStreamPosition = { readonly epoch: string; readonly seq: number; readonly order: number };

/** A historical-position read: the rows directly older than row `before`, or
 *  newer than row `after`, at most `limit` (DESKTOP_TRANSCRIPT_HISTORY_PAGE_ITEMS)
 *  within `byteBudget`. It never moves the session's shared window. */
export interface DesktopTranscriptHistoryRequest {
  before?: string;
  after?: string;
  limit: number;
  byteBudget?: number;
  /** The boundary row's position as an earlier answer named it (`positions` or `positionEdges`). */
  position?: string;
  /** Where the page before this one said the history goes on in this direction (`olderCursor`, `newerCursor`): the read
   *  starts there, whatever row `before`/`after` names. */
  cursor?: string;
}

/** The answer: `reset` when the boundary row is gone (compaction, rewind),
 *  `unsupported` when the daemon predates historical-position reads. */
export interface DesktopTranscriptHistoryPage {
  items: DesktopTranscriptItem[];
  hasOlder: boolean;
  hasNewer: boolean;
  /** Per row (aligned with `items`): its position, or null when it needs none. */
  positions?: (string | null)[];
  /** Both ends of a grouped row, independent of the direction that fetched it. */
  positionEdges?: ({ before?: string; after?: string } | null)[];
  /** The core's own continuation past the page's oldest and newest item, when more lies there: a page whose items fold to
   *  no row (thinking with no word) still says where the next one begins. */
  olderCursor?: string;
  newerCursor?: string;
  reset?: boolean;
  unsupported?: boolean;
}

/** The most rows one historical-position read carries. */
export const DESKTOP_TRANSCRIPT_HISTORY_PAGE_ITEMS = 512;

export const CORE_TRANSCRIPT_HISTORY_POSITION = /^h1:\d{1,10}:[^\r\n]{1,512}$/;
/** A history continuation (`DesktopTranscriptHistoryRequest.cursor`): a core position or an item id. */
export const validTranscriptHistoryCursor = (value: unknown): value is string =>
  typeof value === 'string' && /^[^\r\n]{1,600}$/.test(value);
export const validTranscriptHistoryPosition = (value: unknown): value is string =>
  typeof value === 'string' &&
  (/^(?:s:\d{1,15}:\d{1,15}|a:\d{1,15}:\d{1,15}:\d{1,15})$/.test(value) ||
    CORE_TRANSCRIPT_HISTORY_POSITION.test(value));

export type DesktopSessionFrameSource = 'live' | 'replay';
export type DesktopSessionLaneEnd = 'gone' | 'unloaded' | 'disconnected';

// Wire form of a session state push (main/state-delta.ts). Streaming publications replace the
// full `items` array with an identity-prefix patch (settled transcript items
// are immutable by identity in the host); the decoder reassembles the
// full snapshot before listeners see it, so renderers keep consuming
// SessionSnapshot. A `base` mismatch (window reload, missed event) triggers a
// resync and the host restarts from a full snapshot.
export interface DesktopStateItemsPatch {
  base: number;
  revision: number;
  /** Older rows revealed above the held list (session lanes only). */
  prepend?: DesktopTranscriptItem[];
  prefix: number;
  append: DesktopTranscriptItem[];
}
export interface DesktopStateStreamingTailPatch {
  prefix: number;
  append: string;
  tail: DesktopTranscriptItem;
}
export interface DesktopStateFieldsPatch {
  base: number;
  revision: number;
  changed: Readonly<Record<string, unknown>>;
  removed: string[];
}
export type DesktopStateWire =
  | (DesktopSessionState & {
      __itemsRevision?: number;
      __itemsPatch?: DesktopStateItemsPatch;
      __streamingTailPatch?: DesktopStateStreamingTailPatch;
      __statePatch?: DesktopStateFieldsPatch;
    })
  | null;

/** IPC-only split-pane lane wire. Preload reconstructs this delta before the
 * renderer-facing DesktopSessionStateUpdate listener runs. */
export type DesktopSessionStateWireUpdate = Omit<DesktopSessionStateUpdate, 'snapshot'> & {
  wire: DesktopStateWire;
};

export interface ToolApprovalDecision {
  approved: boolean;
  reason?: string;
  /** ask_user answers, aligned by index with the questions; null = unanswered. */
  answers?: Array<{ selected: string[]; text?: string } | null>;
  /** ask_user: the composer message that answered the question; `instead`: the person's words. */
  reply?: string;
  /** Human-in-the-loop response (human-gate/requests.mjs); never carries a
   *  secret value — that goes through provideSecretInput or
   *  provideHandoffValue only. `instead` (secret, takeover) is made by
   *  handoff-answer.ts `insteadDecision`. */
  response?: 'approve' | 'deny' | 'edit-and-approve' | 'provide-secret' | 'skip' | 'done' | 'instead';
  /** edit-and-approve: the card's edited text for the request's editable fields. */
  editedArgs?: Record<string, string>;
  /** `session`: allow this action kind for the rest of this session only. */
  remember?: 'once' | 'session' | 'agent' | 'always';
  /** permission: the chosen scope id. */
  scope?: string;
  /** Host-stamped name of the device that answered. */
  device?: string;
}

export interface DesktopModelEffortOption {
  value: string;
  label: string;
}

export interface DesktopModelParameterOption {
  id: string;
  label: string;
  kind: 'boolean' | 'enum';
  options: Array<{ value: string; label: string; contextWindow?: number }>;
}

export interface DesktopModelOption {
  provider: string;
  model: string;
  display: string;
  created?: number;
  releaseDate?: string;
  contextWindow?: number;
  maxContextWindow?: number;
  family?: string;
  latest?: boolean;
  /** Free-form secondary line; media lanes use it for the provider name. */
  description?: string;
  /** A custom provider's registered name, so the picker needs no setup call. */
  providerName?: string;
  supportsVision?: boolean;
  /** Whether the model reads audio / video files; absent when no source says. */
  supportsAudioInput?: boolean;
  supportsVideoInput?: boolean;
  effortOptions: DesktopModelEffortOption[];
  fastCapable: boolean;
  fastEfforts?: string[];
  fastPreferred: boolean;
  savedEffort?: string;
  /** Core-resolved default effort for this model row (`null` when core sends no default effort, e.g. Gemini 2.5 budget-only). */
  resolvedEffort?: string | null;
  savedFast?: boolean;
  savedEffortAuto?: boolean;
  defaultFast?: boolean;
  /** Effort can change per turn without breaking the prompt cache, so the
   *  Auto effort switch applies to this model. */
  autoEffortCapable?: boolean;
  modelParameterOptions?: DesktopModelParameterOption[];
  parameterVariants?: Array<Record<string, string>>;
  defaultModelParameters?: Record<string, string>;
  savedModelParameters?: Record<string, string>;
  savedContextPercent?: number;
  /** A saved exact Context window; the model saves either this or savedContextPercent. */
  savedContextTokens?: number;
  /** Model management: the user's explicit /model visibility choice; absent
   *  means the picker's default listing (family limit). */
  savedHidden?: boolean;
  /** Model management favorite: listed first in /model. */
  favorite?: boolean;
  /** Set only on a quick answer the daemon served from its loaded catalog:
   *  that answer is already the full catalog, so no full read has to follow. */
  catalogComplete?: true;
  /** Set on every row of an answer some provider was missing from (failed or
   *  timed out); absent on complete answers. */
  catalogPartial?: true;
  /** Providers missing from a partial answer. */
  catalogMissing?: string[];
  /** Daemon epoch ms after which a partial answer should be fetched again. */
  catalogRetryAt?: number;
  /** `acp`: an external agent's entry; the agent runs its own loop, model and tools. */
  runner?: 'acp';
  /** The external agent's id. */
  agent?: string;
  /** The session controls that do not apply on this route (`compaction`, `effort`, `autoEffort`, `fast`,
   *  `contextWindow`, `fallbacks`). */
  notApplicable?: string[];
}

export interface DesktopModelCatalogOptions {
  force?: boolean;
  refresh?: boolean;
  quick?: boolean;
  /** The reply is `{ models, completeProviders, failedProviders, hiddenModels }` instead of the bare rows. */
  withCatalogState?: boolean;
}

export interface DesktopModelSelection {
  provider: string;
  model: string;
  effort?: string;
  /** Core-resolved effective effort carried on read routes (`null` when core sends none); never written back. */
  effectiveEffort?: string | null;
  fast?: boolean;
  /** Explicit per-route Auto reasoning choice (`true` = Auto, `false` = manual level). */
  effortAuto?: boolean;
  /** Legacy pre-update Auto flag, accepted only during one-time conversion on load. */
  autoEffort?: boolean;
  modelParameters?: Record<string, string>;
  contextPercent?: number;
  /** Exact window (positive integer); overrides contextPercent. */
  contextTokens?: number;
  /** The provider account the primary model is pinned to; null clears the pin (Auto), absent keeps it. */
  account?: string | null;
  /** The Lead's ordered fallback models (leaf selections); [] clears, absent keeps the stored list. */
  fallbacks?: DesktopModelSelection[];
  /** Compare-and-set: the runtime applies the selection only while the route
   *  it targets still has no model, so a model picked meanwhile is kept. */
  onlyIfEmpty?: boolean;
}

export interface DesktopPromptTextPart {
  type: 'text';
  text: string;
}

export interface DesktopPromptImagePart {
  type: 'image';
  data: string;
  mimeType: string;
  /** The id of the `pastedImages` entry this image is: what ties the entry's name to this part, whatever order either is in. */
  pasteId?: number;
  /** Where the file was picked, on the PC the core runs on. */
  sourcePath?: string;
}

export interface DesktopPromptFilePart {
  type: 'file';
  data: string;
  mimeType: string;
  filename?: string;
  /** Where the file was picked, on the PC the core runs on. */
  sourcePath?: string;
}

export type DesktopPromptContent =
  string | Array<DesktopPromptTextPart | DesktopPromptImagePart | DesktopPromptFilePart>;

export type DesktopPromptPriority = 'now' | 'next' | 'later';

export interface DesktopPromptAttachment {
  id: number;
  type: 'image';
  content?: string;
  attachmentRef?: string;
  sizeBytes?: number;
  mediaType: string;
  filename?: string;
  sourcePath?: string;
  metadataText?: string;
  /** Store ref and type of the file as picked, when `content` is a resized copy. */
  originalRef?: string;
  originalMediaType?: string;
}

export interface DesktopPastedText {
  id: number;
  text?: string;
  attachmentRef?: string;
  sizeBytes?: number;
  chars?: number;
  filename?: string;
  mimeType?: string;
  /** Where the file was picked, on the PC the core runs on. */
  sourcePath?: string;
  source?: 'file' | 'paste';
}

export interface DesktopSubmitOptions {
  /** Renderer-generated correlation id reused by the session queue/transcript. */
  id?: string;
  /** Wall-clock submit time for privacy-safe queue/steering latency diagnostics. */
  submittedAt?: number;
  displayText?: string;
  /** Create a new task as a Goal without emitting a visible bootstrap prompt. */
  goalCommand?: string;
  /** Retry of a failed turn: when the turn produced no output, the runtime
   *  rewinds its unanswered prompt so the resubmission reaches the model once. */
  retryFailedTurn?: boolean;
  priority?: DesktopPromptPriority;
  pastedImages?: Record<string, DesktopPromptAttachment>;
  pastedTexts?: Record<string, DesktopPastedText>;
  /** A runtime kickoff (a new agent's greeting turn): the model reads it, the
   *  transcript and the queue never show it as the user speaking. */
  kickoff?: boolean;
  /** Host-stamped name of the device that sent this (see session-device.ts).
   *  Request validation rejects it from a caller. */
  device?: string;
  /** Host-only: a group-room member turn's place in a bot-to-bot chain
   *  (bot-hops.mjs), from the send or relay it answers. Request validation
   *  rejects it from a caller. */
  hop?: number;
  /** Host-only: the newest user row of the room log a group-room member turn's
   *  prompt shows. Request validation rejects it from a caller. */
  roomRow?: string;
  /** Host-only: a group-room member's relay turn of its reported work is
   *  system-caused (src/runtime/shared/prompt-origin.mjs). Request validation
   *  rejects it from a caller. */
  origin?: 'agent-report';
}

export interface DesktopAbortOptions {
  /** Host-stamped name of the device cancelling. */
  device?: string;
  /** Rewind a submitted prompt only when the composer was empty at cancel. */
  restorePrompt?: boolean;
  /** Renderer submission identity used to reclaim an accepted prompt before
   *  its busy projection reaches the pane. */
  submissionId?: string;
}

/** "Send now" on a queued message (the core's `turn/takeover`): one command per press. */
export interface DesktopTurnTakeover {
  /** The press's own id, the same on every send of it: a repeat is answered the first one's receipt. */
  opId: string;
  /** The turn the user saw running; any other turn is left alone. */
  turnId: string;
  /** The queued message: its queue id, or the submission it answers. */
  queuedId: string;
}

/** Why the core refused a takeover (`TakeoverRefusal`). */
export type DesktopTurnTakeoverRefusal =
  | 'noRunningTurn'
  | 'turnNotTakeable'
  | 'stopClaimed'
  | 'takenOver'
  | 'tooLate'
  | 'turnMismatch'
  | 'messageUndeliverable';

/** The core's receipt of a takeover (`TurnTakeoverResponse`): what became of the message. Accepted, it is the next
 *  turn's input (`successor`). Refused, nothing was changed: it is still queued as it was (`queued`), or it is no longer
 *  queued (`consumed`: a turn took it, or it was removed or handed back). How the ended turn reads comes from its end
 *  row, never from here. */
export type DesktopTurnTakeoverReceipt =
  | {
      kind: 'accepted';
      turnId: string;
      queuedId: string;
      /** The submission the message answers, which the row of the turn it starts carries. */
      submissionId?: string;
      /** The named turn was asked to stop for the message; false: it was already at its end and was left to finish. */
      interruptRequested: boolean;
      message: 'successor';
      /** The pasted images and texts of the taken-over turn's prompt, which is not handed back. */
      discardPastedImages?: unknown;
      discardPastedTexts?: unknown;
    }
  | {
      kind: 'refused';
      turnId: string;
      queuedId: string;
      reason: DesktopTurnTakeoverRefusal;
      message: 'queued' | 'consumed';
    };

export interface DesktopNewTaskDraft {
  projectPath?: string;
  route?: DesktopModelSelection;
  workflowId?: string;
  orchestrationMode?: DesktopOrchestrationMode;
  /** The draft picked a branch or "New worktree": entered before the prompt is sent. */
  worktree?: DesktopNewTaskWorktree;
  /** The name the user gave the draft: the task starts with it as its own locked title. */
  title?: string;
}

export interface DesktopNewTaskSubmitResult {
  accepted: boolean;
  sessionId: string;
  snapshot: SessionSnapshot;
}

import type {
  DesktopPendingUndoState,
  DesktopQuotaResume,
  DesktopSessionWorkspace,
  DesktopThreadDamage,
  ToolApprovalResult,
} from '../shared/contract';

export type RecordValue = Record<string, unknown>;
export type Project = string;
export type TurnEndChangeFile = {
  path: string;
  oldPath?: string;
  status: 'A' | 'M' | 'D' | 'R';
  additions: number;
  deletions: number;
  binary?: boolean;
  ignored?: true;
  outside?: true;
  outsideTools?: true;
  unmeasured?: boolean;
  state?: 'applied' | 'reverted';
  reason?: string;
};

export type TurnEndChanges = {
  root?: string;
  files: readonly TurnEndChangeFile[];
};

export type TranscriptItem = RecordValue & {
  id?: string | number;
  /** Stable message identity, live and restored (unlike `id` of restored rows). */
  messageId?: string;
  /** Delivered into the thread outside any turn: bot chat groups it by time only (agentChatPlace). */
  posted?: boolean;
  kind?: string;
  text?: string;
  at?: number;
  model?: string;
  modelId?: string;
  provider?: string;
  agent?: string;
  /** Device that submitted this prompt (user rows only). */
  device?: string;
  /** The bot that sent this user-kind row into this chat (a bot's `session send`). */
  fromAgent?: string;
  /** The other session that sent this user-kind row, and its title then (a bot's: its name). */
  fromSession?: string;
  fromName?: string;
  /** A message the model read inside its running turn (user rows only). */
  steered?: boolean;
  /** A person typed it, as the core recorded or this client submitted it: shown whatever its text (user rows only). */
  typed?: boolean;
  /** A prompt that waited in the queue and started its turn: read like a steered one (user rows only). */
  fromQueue?: boolean;
  /** A message sent while a turn runs that the model has not read yet: it
   *  waits for the next step boundary (`pending`), runs after the turn (a
   *  slash command, `held`), is being sent now (`sending`), or could not be
   *  sent (`failed`). */
  steer?: 'pending' | 'held' | 'sending' | 'failed';
  /** The turn checkpoint a `user` prompt opened or a `turndone` closed. */
  checkpointId?: string;
  /** Sealed changed-file summary carried on `turndone` from the core's turn-review seal. */
  changes?: TurnEndChanges;
  /** A row a compaction took out of the model context: display-only. */
  archived?: boolean;
  name?: string;
  args?: unknown;
  result?: unknown;
  rawResult?: unknown;
  /** Structured twin of a tool result's text (e.g. the Computer Use capability
   *  refusal; a `visualize` call's owner conversation, `ownerSessionId`). */
  toolMeta?: { code: string; missing: string[]; ownerSessionId?: string };
  isError?: boolean;
  /** A stored tool call that ended with its turn and has no result: not answered. */
  stopped?: boolean;
  streaming?: boolean;
  expanded?: boolean;
  count?: number;
  completedCount?: number;
  /** A tool row from an imported conversation: the calls are counted by name; their results were never imported. */
  imported?: boolean;
  detail?: string;
  code?: string;
  params?: Record<string, string>;
  label?: string;
  status?: string;
  tone?: string;
  verb?: string;
  elapsedMs?: number;
  /** `turndone` and `loopdone` rows: when the first turn of the row's loop started (absent on ends stored before loops were
   *  recorded). */
  loopStartedAt?: number;
  /** The row that closed its loop (a `turndone`, or a `loopdone` when the loop closed between turns): when it settled. */
  loopSettledAt?: number;
  startedAt?: number;
  completedAt?: number;
  liveOutput?: string;
  outputTokens?: number;
  errorCount?: number;
  callErrorCount?: number;
  exitErrorCount?: number;
  images?: Array<{ id?: number | null; name?: string; mimeType?: string; bytes?: number; attachmentRef?: string }>;
  /** User rows: the attachments the message carries, by the content hash the host stores them under;
   *  task reports and room speech: the files the turn returned. */
  attachments?: Array<{ id: string; kind: 'image' | 'file' | 'text'; name: string; mimeType: string; size: number }>;
  /** Restored rows: each image's stored original, by the `[Image: …]` line that draws it. */
  imageRefs?: Array<{ line: string; ref?: string }>;
  /** A group-room row (agent-room.mjs): who spoke, a pass, a limit notice,
   *  or (host overlay) the member speaking now. */
  room?: TranscriptRoomRow;
};

export type TranscriptRoomRow = {
  id?: string;
  kind: 'user' | 'speech' | 'pass' | 'cap' | 'stopped' | 'interrupted' | 'notice' | 'typing';
  speaker?: string;
  name?: string;
  /** A user line another session sent: that session, the bot whose it is, and the name to show. */
  fromSession?: string;
  fromAgent?: string;
  fromName?: string;
  /** A typing row: nobody types, the room is choosing the next speaker (the core's hand-off band). */
  deciding?: boolean;
  /** The members a user message or a member's @mention addresses, in order. */
  to?: string[];
  toName?: string[];
  failed?: boolean;
  /** A failed pass: every member a run of failures stands for, and why. */
  names?: string[];
  reason?: string;
  /** What a notice, or the refused audio or video of a failed pass, is worded by. */
  code?: string;
  params?: Record<string, string>;
  limit?: 'rounds' | 'messages' | 'usage';
  /** A usage-limit stop: what ran out, on which model, and when it resets. */
  usage?: {
    kind: 'quota_exhausted' | 'entitlement' | 'billing';
    provider: string;
    model: string;
    resetAt: number | null;
  };
  rounds?: number;
  messages?: number;
};

export type Approval = RecordValue & {
  id?: string;
  name?: string;
  /** 'question' = an ask_user card (args.questions) instead of an allow/deny one. */
  kind?: string;
  reason?: string;
  args?: unknown;
  cwd?: string;
};
export type ToastAction = { label: string; run(): void };
export type Toast = RecordValue & {
  id?: string | number;
  text?: string;
  message?: string;
  tone?: string;
  code?: string;
  params?: Record<string, string>;
  detail?: string;
  /** The raw error behind a fixed headline (`text`); shown only under "Show details". */
  details?: string;
  /** `text` is the app's own sentence: an error toast heads with it as written. */
  headline?: boolean;
  action?: ToastAction;
  /** Stays until it is closed: by the user, or by its owner. */
  standing?: boolean;
  /** The user closed it. */
  onDismiss?(): void;
};
export type TodoStatus = 'pending' | 'in_progress' | 'completed' | 'abandoned';
export type TodoTask = {
  content: string;
  status: TodoStatus;
  note?: string;
};
export type TodoPhase = { name: string; tasks: TodoTask[] };
/** The session's step list; absent or null when empty. */
export type TodoSnapshot = {
  phases: TodoPhase[];
  completed: number;
  abandoned: number;
  total: number;
};
export type GoalSnapshot = {
  id?: string;
  // Bumped when the runtime delivers a "budget nearly over" warning, so a
  // surface can tell that crossing apart from an ordinary state update.
  warningRevision?: number;
  sessionId?: string;
  objective?: string;
  title?: string;
  status?: 'active' | 'paused' | 'blocked' | 'usage_limited' | 'duration_reached' | 'complete' | 'stopped';
  pauseReason?: 'user' | 'waiting';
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
  stoppedAt?: number | null;
};
export type Snapshot = RecordValue & {
  items?: TranscriptItem[];
  /** `items` is a tail window with older history available on demand. */
  transcriptHasOlder?: boolean;
  /** What the core holds above the tail window, the id of the oldest core item the window holds, and the window's
   *  generation (DesktopSessionState). */
  transcriptHistory?: 'held' | 'older';
  transcriptWindowStart?: string;
  /** The stored records a positioned window holds, whatever rows they draw. */
  transcriptHeldRecords?: number;
  transcriptGeneration?: number;
  /** Monotonic authoritative sync revision (fresh `thread/snapshot` or reconnect replay completion). */
  snapshotRevision?: number;
  /** A retained phone feed caught up visually, without replacing the authoritative snapshot. */
  catchUpRevision?: number;
  /** Intermediate phone reconnect replay frame before `replayComplete`: not yet authoritative. */
  replayPending?: true;
  /** A provisional stored tail, not a live lane or a completed recovery. */
  transcriptPreview?: true;
  /** A preview this phone stored of its last view (remote-stored-view.ts): shown while the PC is not connected yet. */
  transcriptStored?: true;
  /** The host is restoring this session's subscription and has not finished: the state shown is the one held before. Read
   *  by the pane's watch only (use-session-lane-read.ts); the frame after the restore does not carry it. */
  restoreOwed?: true;
  streamingTail?: TranscriptItem | null;
  /** The thought the model is at (`kind: 'thought'`), its words so far; it joins `items` under its own id once whole. */
  streamingThought?: TranscriptItem | null;
  busy?: boolean;
  commandBusy?: boolean;
  queued?: unknown[];
  toolApproval?: Approval | null;
  toolApprovalResult?: ToolApprovalResult | null;
  shownApprovalResult?: ToolApprovalResult | null;
  /** Approvals waiting behind `toolApproval`: its own, and copies of sessions
   *  this chat delegated or handed work to (the dock's "1/N"). */
  toolApprovalsWaiting?: number;
  /** The pending ask_user questions of sessions this chat handed work to,
   *  each shown at that session's hand-off line (`sessionId`: the asking
   *  session) and answered through this chat; never in the transcript. One
   *  carrying `record` (the result its call returned) is settled: it shows as
   *  the answered card the asking session keeps, and is never answered. */
  handoffQuestions?: Array<Approval & { record?: string }>;
  promptRestore?: { id: string; ids: string[]; text: string; device: string; at: number } | null;
  pendingUndo?: DesktopPendingUndoState | null;
  /** What an undo preview's token covers on the thread (`thread/undoScope/updated`). */
  undoScope?: string;
  /** The stored conversation is damaged and takes no message (`thread/damage/updated`); absent on a healthy one. */
  damage?: DesktopThreadDamage | null;
  cwd?: string;
  /** The Lead's live workspace (execution root, worktree binding, revision). */
  workspace?: DesktopSessionWorkspace | null;
  project?: Project | null;
  currentProject?: Project | null;
  recentProjects?: Project[];
  toasts?: Toast[];
  /** Setup tool `open`: navigate to the settings surface named by this slash
   *  command. `seq` increases per request so a repeat of the same command
   *  still fires. */
  setupUiRequest?: { id: string; at: number } | null;
  /** Setup tool mutation: settings readers re-read; `seq` increases per change. */
  setupChanged?: { action: string; seq: number; at?: number } | null;
  failedTurnKeys?: string[];
  sessionId?: string;
  provider?: string;
  model?: string;
  /** The account the selected route's primary model is pinned to; absent when unpinned. */
  accountPin?: string | null;
  sessionProvider?: string | null;
  sessionModel?: string | null;
  effort?: string;
  /** Effort the runtime resolved for the turn in flight (Auto judge); null/absent when none. */
  turnEffort?: string | null;
  fast?: boolean;
  fastCapable?: boolean;
  /** Explicit per-route Auto reasoning choice (`true` = Auto, `false` = manual level). */
  effortAuto?: boolean;
  modelParameters?: Record<string, string>;
  contextPercent?: number;
  /** Exact context window in force (only when it is a non-default value). */
  contextTokens?: number;
  contextDefaultPercent?: number;
  selectedContextWindow?: number;
  spinner?: RecordValue | null;
  /** The session's open turn loop (the core's runtime `turnLoop`), absent while none is open: its start and what holds it. */
  turnLoop?: {
    startedAt?: number;
    turnId?: string;
    running?: number;
    queued?: number;
    shells?: number;
    reports?: number;
  } | null;
  commandStatus?: RecordValue | null;
  goal?: GoalSnapshot | null;
  todo?: TodoSnapshot | null;
  quotaResume?: DesktopQuotaResume | null;
  progressHint?: {
    text?: string;
    percent?: number;
    processHandle?: string;
    outputTail?: string;
  } | null;
  promptHistoryList?: unknown[];
  desktopSessionTitle?: string;
  stats?: RecordValue;
  contextWindow?: number;
  displayContextWindow?: number;
  autoCompactTokenLimit?: number;
  agentWorkers?: RecordValue[];
  agentJobs?: RecordValue[];
  activeTools?: {
    explore?: { count?: number; startedAt?: number };
    web_search?: { count?: number; startedAt?: number };
    shell?: { count?: number; startedAt?: number };
    agent?: { count?: number; startedAt?: number };
  } | null;
  shellJobs?: {
    count?: number;
    elapsedLabel?: string;
    jobs?: Array<{
      taskId?: string;
      task_id?: string;
      command?: string;
      /** What the core names the command by on its row (`row_label`). */
      label?: string;
      cwd?: string;
      startedAt?: number | string | null;
      /** Killed, but not every process is confirmed gone; the folder stays held. */
      terminationUnconfirmed?: boolean;
    }>;
    /** Recently finished background jobs; never part of `count`. */
    finished?: Array<{
      taskId?: string;
      task_id?: string;
      command?: string;
      label?: string;
      cwd?: string;
      startedAt?: number | string | null;
      status?: string;
      exitCode?: number | null;
      finishedAt?: number | string | null;
      /** The core delivered the job's result to the conversation. */
      delivered?: true;
      /** No completion notice is pending and none will ever be sent. */
      undeliverable?: true;
    }>;
  };
  workflow?: RecordValue | null;
  orchestrationMode?: import('../shared/contract').DesktopOrchestrationMode;
  pendingWorkflowSwitch?: boolean;
  pendingOrchestrationModeSwitch?: boolean;
};

export const EMPTY_SNAPSHOT: Snapshot = { items: [], queued: [] };
export const EMPTY_TRANSCRIPT_ITEMS: TranscriptItem[] = [];

/** Legacy shared Unified/Split key; the three surfaces below persist
 *  separately now and only read this one as the first-run fallback. */
export const REVIEW_DIFF_STYLE_KEY = 'mixdog.review-diff-style.v1';
/** Unified/Split is remembered PER SURFACE: the Source Control diff
 *  tab, the TurnReview bar above the composer, the Session Diff dock's tab. */
export const SCM_DIFF_STYLE_KEY = 'mixdog.scm-diff-style.v1';
export const TURN_REVIEW_DIFF_STYLE_KEY = 'mixdog.turn-review-diff-style.v1';
export const SESSION_DIFF_STYLE_KEY = 'mixdog.session-diff-style.v1';
/** The composer chip's and Changes pane's one global source (uncommitted, branch, …). */
export const SESSION_CHANGES_SOURCE_KEY = 'mixdog.session-changes-source.v1';

export type DiffStyle = 'unified' | 'split';

export function readDiffStyle(key: string): DiffStyle {
  try {
    const own = window.localStorage.getItem(key);
    if (own === 'split' || own === 'unified') return own;
    return window.localStorage.getItem(REVIEW_DIFF_STYLE_KEY) === 'split' ? 'split' : 'unified';
  } catch {
    return 'unified';
  }
}

export function writeDiffStyle(key: string, style: DiffStyle): void {
  try {
    window.localStorage.setItem(key, style);
  } catch {
    /* persistence only */
  }
}

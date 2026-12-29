import { useCallback, useEffect, useMemo, useSyncExternalStore } from 'react';
import { desktopAgentActivityState, isAwaitingTaskDesktopAgentEntry } from '../shared/agent-activity';
import type { DesktopAgentPoolRow } from '../shared/contract';
import type { DesktopShellJobsState } from '../shared/contract-session';
import { sessionAttention, type SessionAttention } from '../shared/session-attention';
import { agentPoolStore, startAgentPool } from './agent-activity-model';
import { withoutDismissedAgentRows } from './agent-dismiss';
import { dismissedJobsRevision, subscribeDismissedJobs } from './background-jobs-dismissed-store';
import { browserApprovalSessionIds, subscribeBrowserApprovalSessions } from './browser-approval-marks';
import {
  catalogApprovalSessionIds,
  catalogQuestionSessionIds,
  subscribeCatalogApprovalSessions,
} from './session-catalog-approvals';
import { windowSectionStore } from './section-store';
import { defaultSessionLaneStore } from './session-lane-store';
import { shellPromptSessionIds, subscribeShellPrompts } from './shell-prompts';

interface SessionAttentionIndex {
  needsUser: ReadonlySet<string>;
  /** The needsUser sessions whose wait is for an answer: an ask_user question (known from a shown session's lane, any
   *  other's from the catalog's `awaitingQuestion`) or a running command's. */
  asking: ReadonlySet<string>;
  failed: ReadonlySet<string>;
  /** Sessions whose own agent, or one under them, waits on background work it handed off: their loop stays open for it. */
  waiting: ReadonlySet<string>;
  /** The waiting sessions whose own agent waits. */
  parked: ReadonlySet<string>;
}

const EMPTY_INDEX: SessionAttentionIndex = {
  needsUser: new Set(),
  asking: new Set(),
  failed: new Set(),
  waiting: new Set(),
  parked: new Set(),
};

/** An agent's state belongs to its own session and to the sessions above it
 *  (its spawn parent and its root owner): a Lead whose worker waits on an
 *  approval needs the user too. */
function agentSessionChain(agent: DesktopAgentPoolRow): string[] {
  return [agent.sessionId, agent.parentSessionId, agent.ownerSessionId]
    .map((id) => String(id || '').trim())
    .filter(Boolean);
}

/** The sessions with a command running in the background, their own or one of their agents', whether or not a window shows
 *  them or their loop waits for it. As it is now: nothing is told when it changes. An older core names no session here, and
 *  marks each of them as waiting. */
export function commandSessionIds(): ReadonlySet<string> {
  const strip = windowSectionStore()?.get('hostShellJobs')?.value as DesktopShellJobsState | undefined;
  const ids = new Set((strip?.jobs ?? []).map((job) => job.threadId ?? '').filter(Boolean));
  for (const agent of agentPoolStore(window.mixdogDesktop).getSnapshot() ?? []) {
    if (ids.has(String(agent.sessionId))) for (const id of agentSessionChain(agent)) ids.add(id);
  }
  return ids;
}

/** The sessions waiting on a tool approval, each from its one current source:
 *  a session shown in a pane whose lane has received a frame since it became
 *  shown (`liveSessionIds`) from its lane, every other one from the host
 *  catalog — a just-opened pane keeps the catalog's mark until its first frame. A lane left behind by a pane keeps its
 *  last frame, so an approval answered elsewhere would stay on it. */
export function effectiveApprovalSessionIds(
  laneApprovalSessionIds: ReadonlySet<string>,
  catalogApprovalSessionIds: ReadonlySet<string>,
  liveSessionIds: ReadonlySet<string>
): ReadonlySet<string> {
  const ids = new Set<string>();
  for (const id of laneApprovalSessionIds) if (liveSessionIds.has(id)) ids.add(id);
  for (const id of catalogApprovalSessionIds) if (!liveSessionIds.has(id)) ids.add(id);
  return ids;
}

export function sessionAttentionIndex(
  pool: readonly DesktopAgentPoolRow[] | null | undefined,
  approvalSessionIds: ReadonlySet<string>,
  browserApprovalSessionIds: ReadonlySet<string> = new Set(),
  questionSessionIds: ReadonlySet<string> = new Set(),
  commandSessionIds: ReadonlySet<string> = new Set()
): SessionAttentionIndex {
  const needsUser = new Set([...approvalSessionIds, ...browserApprovalSessionIds, ...commandSessionIds]);
  const asking = new Set([
    ...[...questionSessionIds].filter((id) => approvalSessionIds.has(id)),
    ...[...commandSessionIds].filter((id) => !approvalSessionIds.has(id)),
  ]);
  const failed = new Set<string>();
  const waiting = new Set<string>();
  const parked = new Set<string>();
  for (const agent of pool || []) {
    const state = desktopAgentActivityState(agent);
    if (state === 'needs-user') for (const id of agentSessionChain(agent)) needsUser.add(id);
    // A failure is the agent's own state: only its own session reads failed
    // (the Lead's row for a Lead turn failure). A sub-agent's failure stays in
    // the agents chip and popover, never on the sessions above it.
    else if (state === 'failed') {
      const own = String(agent.sessionId || '').trim();
      if (own) failed.add(own);
    } else if (state === 'waiting' && isAwaitingTaskDesktopAgentEntry(agent)) {
      const own = String(agent.sessionId || '').trim();
      if (own) parked.add(own);
      for (const id of agentSessionChain(agent)) waiting.add(id);
    }
  }
  // A pool agent's approval on the same session outranks the question mark.
  for (const agent of pool || []) {
    if (desktopAgentActivityState(agent) === 'needs-user') for (const id of agentSessionChain(agent)) asking.delete(id);
  }
  for (const id of browserApprovalSessionIds) asking.delete(id);
  if (needsUser.size === 0 && failed.size === 0 && waiting.size === 0) return EMPTY_INDEX;
  return { needsUser, asking, failed, waiting, parked };
}

/** The status one session shows, from the index plus the caller's own
 *  working and unread answers. */
export function sessionAttentionOf(
  index: SessionAttentionIndex,
  sessionId: string,
  { running = false, unread = false }: { running?: boolean; unread?: boolean } = {}
): SessionAttention | '' {
  return sessionAttention({
    needsUser: index.needsUser.has(sessionId),
    asking: index.asking.has(sessionId),
    failed: index.failed.has(sessionId),
    // A session above a waiting agent may be working itself.
    waiting: index.waiting.has(sessionId) && (!running || index.parked.has(sessionId)),
    running,
    unread,
  });
}

function sameIds(left: ReadonlySet<string>, right: ReadonlySet<string>): boolean {
  if (left.size !== right.size) return false;
  for (const id of left) if (!right.has(id)) return false;
  return true;
}

type AttentionPoolStore = ReturnType<typeof agentPoolStore>;
interface AttentionSelection {
  rows: readonly DesktopAgentPoolRow[] | null;
  approvals: ReadonlySet<string>;
  questions: ReadonlySet<string>;
  browserApprovals: ReadonlySet<string>;
  catalogApprovals: ReadonlySet<string>;
  catalogQuestions: ReadonlySet<string>;
  liveSessions: ReadonlySet<string>;
  commandPrompts: ReadonlySet<string>;
  dismissedRevision: number;
  index: SessionAttentionIndex;
}
const selections = new WeakMap<AttentionPoolStore, AttentionSelection>();

/** The index for the store's current inputs, as the SAME object while its
 *  sets are unchanged: a pool frame (each reconcile, each running agent's
 *  progress) re-renders a subscriber only when an attention mark changes. */
function selectSessionAttentionIndex(store: AttentionPoolStore): SessionAttentionIndex {
  const rows = store.getSnapshot();
  const approvals = defaultSessionLaneStore.approvalSessionIds();
  const questions = defaultSessionLaneStore.questionSessionIds();
  const browserApprovals = browserApprovalSessionIds();
  const catalogApprovals = catalogApprovalSessionIds();
  const catalogQuestions = catalogQuestionSessionIds();
  const liveSessions = defaultSessionLaneStore.liveSessionIds();
  const commandPrompts = shellPromptSessionIds();
  const dismissedRevision = dismissedJobsRevision();
  const cached = selections.get(store);
  if (
    cached &&
    cached.rows === rows &&
    cached.approvals === approvals &&
    cached.questions === questions &&
    cached.browserApprovals === browserApprovals &&
    cached.catalogApprovals === catalogApprovals &&
    cached.catalogQuestions === catalogQuestions &&
    cached.liveSessions === liveSessions &&
    cached.commandPrompts === commandPrompts &&
    cached.dismissedRevision === dismissedRevision
  ) {
    return cached.index;
  }
  const next = sessionAttentionIndex(
    withoutDismissedAgentRows(rows),
    effectiveApprovalSessionIds(approvals, catalogApprovals, liveSessions),
    browserApprovals,
    // A lane's question kind counts only while that lane is live: a left
    // session's cached question must not mask its catalog approval. Every
    // other session's kind comes from the catalog.
    new Set([
      ...[...questions].filter((id) => liveSessions.has(id)),
      ...[...catalogQuestions].filter((id) => !liveSessions.has(id)),
    ]),
    commandPrompts
  );
  const kept = cached?.index ?? EMPTY_INDEX;
  const needsUser = sameIds(kept.needsUser, next.needsUser) ? kept.needsUser : next.needsUser;
  const index =
    needsUser === kept.needsUser &&
    sameIds(kept.asking, next.asking) &&
    sameIds(kept.failed, next.failed) &&
    sameIds(kept.waiting, next.waiting) &&
    sameIds(kept.parked, next.parked)
      ? kept
      : { ...next, needsUser };
  selections.set(store, {
    rows,
    approvals,
    questions,
    browserApprovals,
    catalogApprovals,
    catalogQuestions,
    liveSessions,
    commandPrompts,
    dismissedRevision,
    index,
  });
  return index;
}

function useAttentionSelection<T>(pick: (index: SessionAttentionIndex) => T): T {
  const poolStore = useMemo(() => agentPoolStore(window.mixdogDesktop), []);
  useEffect(() => startAgentPool(poolStore), [poolStore]);
  const subscribe = useCallback(
    (listener: () => void) => {
      const releases = [
        poolStore.subscribe(listener),
        defaultSessionLaneStore.subscribeApprovals(listener),
        subscribeBrowserApprovalSessions(listener),
        subscribeCatalogApprovalSessions(listener),
        subscribeShellPrompts(listener),
        subscribeDismissedJobs(listener),
      ];
      return () => {
        for (const release of releases) release();
      };
    },
    [poolStore]
  );
  const select = useCallback(() => pick(selectSessionAttentionIndex(poolStore)), [pick, poolStore]);
  return useSyncExternalStore(subscribe, select, select);
}

const wholeIndex = (index: SessionAttentionIndex) => index;
export function useSessionAttentionIndex(): SessionAttentionIndex {
  return useAttentionSelection(wholeIndex);
}

const needsUserOf = (index: SessionAttentionIndex) => index.needsUser;
/** The sessions waiting for the user alone: an agent that fails or waits on its own work changes nothing here. */
export function useSessionsNeedingUser(): ReadonlySet<string> {
  return useAttentionSelection(needsUserOf);
}

/** What one session waits on the user for: an answer, an approval, or nothing (''). */
export function useSessionNeedOfUser(sessionId: string): 'question' | 'approval' | '' {
  const pick = useCallback(
    (index: SessionAttentionIndex) => {
      if (!index.needsUser.has(sessionId)) return '';
      return index.asking.has(sessionId) ? 'question' : 'approval';
    },
    [sessionId]
  );
  return useAttentionSelection(pick);
}

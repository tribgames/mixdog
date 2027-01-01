import { useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode, type RefObject } from 'react';
import { isAgentHomeSessionId } from '../shared/core-src/runtime/agent/orchestrator/session/agent-home.mjs';
import { BROWSER_SECRET_SELF_DECISION } from '../shared/contract-browser';
import { isOtherDevice } from '../shared/session-devices';
import type { ToolApprovalDecision } from '../shared/contract';
import {
  ApprovalCard,
  approvalCardModel,
  approvalRecordLabel,
  publishHeldSettlements,
  releaseApprovalCardState,
  retainHeldSettlements,
} from './ApprovalCard';
import { takeHandedOver, useHandedOver } from './conversation-handed-over';
import { BrowserApprovalCard, useBrowserApprovals } from './BrowserApprovalHost';
import { endBrowserTakeover } from './browser-takeover-input';
import { QuestionCard } from './QuestionCard';
import { AskUserRecord, formatLocalAskUserResult } from './ask-user-record';
import { useAgentChatSession } from './agent-chat-mode';
import { approvalQuestions, buildAnswers, type QuestionDraft, questionDraftAnswered } from './question-card-logic';
import type { ComposerIslandFlash } from './ComposerIsland';
import type { ConversationView } from './desktop-snapshot-store';
import type { TranscriptItem } from './desktop-types';
import { useConversationReleaseHold } from './conversation-release';
import { t } from './i18n';
import { approvalInstanceKey } from './renderer-logic.mjs';
import { ShellPromptCard, ShellPromptNotice } from './ShellPromptCard';
import { useShellPromptFlash, useShellPrompts } from './shell-prompts';
import { RETIRED_APPROVAL_MS, type RetiredApproval, useRetiredApproval } from './use-retired-approval';
import { useRelayedQuestion } from './use-relayed-question';
import { useUnsentInput } from './use-unsent-input';
import { useViewerDevice } from './use-viewer-device';

/** A refusal the core did not confirm as a decision: the card clears its resolving state and can be answered again. */
export const UNCONFIRMED = 'unconfirmed';
/** `device`: the device the core says answered the request ('' when it names none). */
type AnsweredElsewhere = { id: string; device: string };

const NO_ITEMS: readonly TranscriptItem[] = [];

/** Tool approvals for the session this pane renders: the pending card and the
 *  approvals this device answered itself. */
type LocalDecidedApproval = RetiredApproval & { sessionId: string; resultBefore: string };

/** The approval this device answered, kept once it left the dock (device ''
 *  names this PC) so the island can say what was decided. It belongs to the
 *  session it was answered in: another chat never shows it. `resultBefore` is
 *  the server's resolved approval at the time of the answer. */
function useLocalDecidedApproval(snapshot: ConversationView, decidedSessionId: string) {
  const [localDecided, setLocalDecided] = useState<LocalDecidedApproval | null>(null);
  const resolved = snapshot.toolApprovalResult;
  const resolvedId = String(resolved?.id ?? '');
  // The latest resolved approval, for an answer whose reply comes back after later snapshots.
  const resolvedRef = useRef(resolved);
  resolvedRef.current = resolved;
  // Retired on the server's update: the resolved state moving on to another
  // approval means this one's trace has been taken (the island shows each
  // trace once, for its own duration, so the entry only has to outlive that).
  useEffect(() => {
    if (!localDecided) return;
    if (localDecided.sessionId !== decidedSessionId) return setLocalDecided(null);
    const own = String(localDecided.approval.id ?? '');
    if (resolvedId && resolvedId !== localDecided.resultBefore && resolvedId !== own) setLocalDecided(null);
  }, [localDecided, decidedSessionId, resolvedId]);
  // Fallback when no later update arrives: the same bound a retired approval
  // from another device is kept for (use-retired-approval.ts).
  useEffect(() => {
    if (!localDecided) return;
    const timer = window.setTimeout(() => setLocalDecided(null), RETIRED_APPROVAL_MS);
    return () => window.clearTimeout(timer);
  }, [localDecided]);
  return { localDecided, setLocalDecided, resolvedRef };
}

const handsOverBrowser = (approval: ConversationView['toolApproval']): boolean =>
  approval?.kind === 'takeover' && approvalCardModel(approval).surface === 'browser';

/** Tells of a browser hand-over that left the conversation with an end: answered on another device, out of time or taken
 *  back. One that is only out of sight (another chat, a lost connection) has none yet. */
function useTakeoverEnd(snapshot: ConversationView, viewer: string): void {
  const waiting = useRef<{ id: string; owner: string; viewer: string } | null>(null);
  useEffect(() => {
    const { toolApproval: pending, toolApprovalResult, shownApprovalResult } = snapshot;
    const id = String(pending?.id ?? '');
    const before = waiting.current;
    const ended = [toolApprovalResult, shownApprovalResult].some((told) => told && String(told.id) === before?.id);
    if (before?.viewer === viewer && before.id !== id && ended) {
      waiting.current = null;
      endBrowserTakeover(before, false);
    }
    if (pending)
      waiting.current = handsOverBrowser(pending) ? { id, owner: String(pending.sessionId || viewer), viewer } : null;
  }, [snapshot, viewer]);
}

export function useConversationApprovals(
  snapshot: ConversationView,
  routeSessionIdRef: RefObject<string>,
  /** `docked`: this view renders the composer dock (a read-only view does
   *  not, so it claims no browser approval and those only mark the session). */
  { docked = true }: { docked?: boolean } = {}
) {
  const decidedLocally = useRef<{ sessionId: string; ids: Set<string> }>({ sessionId: '', ids: new Set() });
  const decidedSessionId = String(snapshot.sessionId || '');
  const pendingApprovalId = String(snapshot.toolApproval?.id ?? '');
  const resolvedApprovalId = String(snapshot.toolApprovalResult?.id ?? '');
  const shownResultId = String(snapshot.shownApprovalResult?.id ?? '');
  // The tool call whose sign-in secret was answered here by opening its page: the takeover that call goes on as opens it
  // once. A turn stopped before that sends none, and a later sign-in is another call's.
  const pageAskedFor = useRef('');
  if (decidedLocally.current.sessionId !== decidedSessionId) {
    decidedLocally.current = { sessionId: decidedSessionId, ids: new Set() };
    pageAskedFor.current = '';
  } else if (decidedLocally.current.ids.size > 0) {
    const relevant = new Set([pendingApprovalId, resolvedApprovalId, shownResultId]);
    for (const id of decidedLocally.current.ids) if (!relevant.has(id)) decidedLocally.current.ids.delete(id);
  }
  const otherDeviceApproval = useRetiredApproval(snapshot, decidedLocally.current.ids);
  const { localDecided, setLocalDecided, resolvedRef } = useLocalDecidedApproval(snapshot, decidedSessionId);
  const retiredApproval =
    otherDeviceApproval ??
    (localDecided &&
    localDecided.sessionId === decidedSessionId &&
    pendingApprovalId !== String(localDecided.approval.id ?? '')
      ? localDecided
      : null);
  // The approval this device tried to answer after another device already had: it belongs to the chat it was refused
  // in, and ends once the snapshot no longer holds that request (the island keeps a shown flash for its own time).
  const [refusedElsewhere, setRefusedElsewhere] = useState<(AnsweredElsewhere & { sessionId: string }) | null>(null);
  useEffect(() => {
    if (!refusedElsewhere) return;
    if (refusedElsewhere.sessionId !== decidedSessionId || refusedElsewhere.id !== pendingApprovalId) {
      setRefusedElsewhere(null);
    }
  }, [refusedElsewhere, decidedSessionId, pendingApprovalId]);
  const answeredElsewhere = refusedElsewhere?.sessionId === decidedSessionId ? refusedElsewhere : null;
  const viewerDevice = useViewerDevice();
  useTakeoverEnd(snapshot, decidedSessionId);
  // Agent mode (agent-chat-mode.ts) narrows both cards to the bubble column together.
  const agentMode = useAgentChatSession(decidedSessionId);
  // Held requests in an agent's home thread fold away once their settling row arrives.
  useEffect(() => {
    if (!isAgentHomeSessionId(decidedSessionId)) return;
    return retainHeldSettlements(decidedSessionId);
  }, [decidedSessionId]);
  useLayoutEffect(() => {
    if (isAgentHomeSessionId(decidedSessionId)) publishHeldSettlements(decidedSessionId, snapshot.items ?? NO_ITEMS);
  }, [decidedSessionId, snapshot.items]);
  useEffect(() => {
    for (const id of [resolvedApprovalId, shownResultId])
      if (id && id !== pendingApprovalId) releaseApprovalCardState(id);
  }, [resolvedApprovalId, shownResultId, pendingApprovalId]);

  const browserPrompts = useBrowserApprovals(docked ? decidedSessionId : '');
  const [openedPrompt, setOpenedPrompt] = useState('');
  const {
    prompts: shellPrompts,
    output: shellOutput,
    maybe: maybePrompt,
  } = useShellPrompts(docked ? decidedSessionId : '', openedPrompt);
  const shellPromptFlash = useShellPromptFlash(docked ? decidedSessionId : '', viewerDevice);
  // The command's question that stands in the dock: what comes after it waits behind it.
  const dockedShellPrompt = useRef('');
  const promptsWaiting = browserPrompts.length + shellPrompts.length;
  const approvalsWaiting = 1 + (Number(snapshot.toolApprovalsWaiting) || 0);
  let approvalDock: ReactNode = null;
  let questionCard: ReactNode = null;
  // Sending a message while a question waits closes the question first.
  let dismissQuestion: (() => Promise<unknown>) | null = null;
  let answerQuestion: ((reply: string) => Promise<unknown>) | null = null;
  // The pending question card's current drafts, kept by the card and outliving it while its row is out of the list.
  const questionDrafts = useRef<QuestionDraft[]>([]);
  const picked = () => questionDrafts.current.some(questionDraftAnswered);
  useUnsentInput(picked);
  useConversationReleaseHold(picked, true);
  // A question that ended is no card of this hook's: the session projection shows its call answered (protocol-client
  // `QuestionBook`) from its end until its record lands.
  const pendingApproval = snapshot.toolApproval;
  // The drafts belong to one approval: a new one starts empty.
  const draftsApprovalId = useRef('');
  if (draftsApprovalId.current !== pendingApprovalId) {
    draftsApprovalId.current = pendingApprovalId;
    questionDrafts.current = takeHandedOver<QuestionDraft[]>(decidedSessionId, `question:${pendingApprovalId}`) ?? [];
  }
  useHandedOver(decidedSessionId, `question:${pendingApprovalId}`, () =>
    picked() ? questionDrafts.current : undefined
  );
  // The approval this device's accepted answer settled and that answer, held
  // only while that same pending instance stays in the snapshot: a render
  // without it (gone, or another id) ends the hold, so a reissued id can be
  // answered. State, so the acceptance itself redraws the card as its record.
  const [answeredHere, setAnsweredHere] = useState<{ id: string; decision: ToolApprovalDecision } | null>(null);
  const held = answeredHere?.id === pendingApprovalId ? answeredHere : null;
  if (answeredHere && !held) setAnsweredHere(null);
  const askingSession = String(pendingApproval?.sessionId || decidedSessionId);
  const askingCall = pendingApproval?.toolCallId ? `${askingSession}\n${pendingApproval.toolCallId}` : '';
  if (pendingApproval && pageAskedFor.current !== askingCall) pageAskedFor.current = '';
  const claimPageOpen = useCallback(() => {
    if (!askingCall || pageAskedFor.current !== askingCall) return false;
    pageAskedFor.current = '';
    return true;
  }, [askingCall]);
  if (pendingApproval && pendingApprovalId !== answeredElsewhere?.id) {
    const resolveDecision = async (decision: ToolApprovalDecision) => {
      const host = window.mixdogDesktop;
      const sessionId = routeSessionIdRef.current;
      const approvalId = pendingApprovalId;
      if (!sessionId) return false;
      const handsOver = pendingApproval.kind === 'secret' && decision.reason === BROWSER_SECRET_SELF_DECISION.reason;
      // Before the answer travels: the takeover can arrive ahead of its reply.
      if (handsOver) pageAskedFor.current = askingCall;
      let accepted: boolean | undefined;
      try {
        accepted = await host.resolveToolApprovalForSession(sessionId, approvalId, decision);
      } finally {
        if (handsOver && accepted !== true) pageAskedFor.current = '';
      }
      // Only while this pane still shows the session it was answered in.
      const sameSession = decidedLocally.current.sessionId === decidedSessionId;
      if (accepted === true && sameSession) decidedLocally.current.ids.add(approvalId);
      if (accepted === true) {
        releaseApprovalCardState(approvalId);
        if (handsOverBrowser(pendingApproval))
          endBrowserTakeover({ id: approvalId, owner: askingSession, viewer: decidedSessionId }, true);
        // An acceptance that lands after the pane moved on to another approval holds nothing: it would replace that one's hold.
        if (draftsApprovalId.current === approvalId) setAnsweredHere({ id: approvalId, decision });
        // A sign-in taken over goes on as the next card, and words in place of done are an answer: nothing was denied.
        if (sameSession && pendingApproval.kind !== 'question' && !handsOver && decision.response !== 'instead') {
          setLocalDecided({
            sessionId: decidedSessionId,
            approval: pendingApproval,
            resultBefore: String(resolvedRef.current?.id ?? ''),
            outcome: { approved: decision.approved === true, device: '' },
          });
        }
      }
      if (accepted === false) {
        // "Another device" is claimed only when the core published this request as decided. A refusal without that (this
        // connection does not hold the request, or the pane's state lags the core's) is not evidence of another device: the
        // pane reads its state again instead, and the card stays answerable until the refreshed state says otherwise.
        const result = resolvedRef.current;
        if (result && String(result.id ?? '') === approvalId) {
          setRefusedElsewhere({
            sessionId: decidedSessionId,
            id: approvalId,
            device: result.device,
          });
        } else {
          // Reproject from the client's current pending list (not the cached frame). Never awaited: the card is answerable
          // again at once, whether or not a read completes.
          try {
            void Promise.resolve(host.resyncSessionState?.(sessionId, { fresh: true })).catch(() => false);
          } catch {
            // A closed bridge leaves the card retryable.
          }
          return UNCONFIRMED;
        }
      }
      return accepted;
    };
    const questions = pendingApproval.kind === 'question' ? approvalQuestions(pendingApproval.args) : null;
    if (questions && held) {
      // This device's answer was accepted; the snapshot has not dropped the
      // approval yet. The call's slot already shows the record that snapshot
      // brings (the live card would show enabled again on a remount, and no
      // card at all would drop the slot until then), no second answer, and
      // the picks are spent.
      questionDrafts.current = [];
      questionCard = (
        <AskUserRecord
          item={{
            kind: 'tool',
            callId: String(pendingApproval.toolCallId ?? ''),
            name: 'ask_user',
            args: pendingApproval.args,
            result: formatLocalAskUserResult(questions, held.decision),
            status: 'done',
          }}
        />
      );
    } else if (questions) {
      questionCard = (
        <QuestionCard
          key={approvalInstanceKey(pendingApproval.id)}
          questions={questions}
          resolve={resolveDecision}
          draftsRef={questionDrafts}
          agentMode={agentMode}
        />
      );
      dismissQuestion = () => resolveDecision({ approved: false, reason: 'dismissed by user' });
      // A composer message answers the question together with the card's picks.
      answerQuestion = (reply) =>
        resolveDecision({
          approved: true,
          answers: buildAnswers(questions, questionDrafts.current),
          reply,
        });
    } else {
      // Every request waiting for this dock: the shown one, those queued
      // behind it (this chat's own, and copies of the sessions it delegated or
      // handed work to), the browser's, and the questions of running commands.
      const waiting = approvalsWaiting + promptsWaiting;
      // Another session's request counts even alone, so the next one reads "1/1".
      const forOther =
        Boolean(pendingApproval.surfaceSessionId) && String(pendingApproval.sessionId || '') !== decidedSessionId;
      approvalDock = (
        <ApprovalCard
          key={approvalInstanceKey(pendingApproval.id)}
          approval={pendingApproval}
          resolve={resolveDecision}
          agentMode={agentMode}
          queue={waiting > 1 || forOther ? `1/${waiting}` : undefined}
          hostSessionId={decidedSessionId}
          claimPageOpen={claimPageOpen}
        />
      );
    }
  }
  const { answerHint, relay, wrapSubmit } = useRelayedQuestion(snapshot, Boolean(pendingApproval), routeSessionIdRef, {
    dismiss: dismissQuestion,
    answer: answerQuestion,
  });
  const [shellPrompt] = shellPrompts;
  const shellStands = Boolean(shellPrompt) && shellPrompt.promptId === dockedShellPrompt.current;
  if (shellPrompt && shellOutput && (shellStands || !(approvalDock || browserPrompts.length))) {
    const waiting = promptsWaiting + (approvalDock ? approvalsWaiting : 0);
    const forOther = Boolean(shellPrompt.originThreadId) && shellPrompt.originThreadId !== decidedSessionId;
    dockedShellPrompt.current = shellPrompt.promptId;
    approvalDock = (
      <ShellPromptCard
        key={shellPrompt.promptId}
        prompt={shellPrompt}
        output={shellOutput}
        queue={waiting > 1 || forOther ? `1/${waiting}` : undefined}
        hostSessionId={decidedSessionId}
      />
    );
  } else {
    dockedShellPrompt.current = '';
    if (!approvalDock && browserPrompts.length > 0) {
      approvalDock = (
        <BrowserApprovalCard
          key={browserPrompts[0].id}
          prompt={browserPrompts[0]}
          queueLabel={promptsWaiting > 1 ? `1/${promptsWaiting}` : undefined}
          hostSessionId={decidedSessionId}
        />
      );
    }
  }
  return {
    approvalDock,
    /** The notice of a command that may be asking; a docked card, which has the composer's place, goes before it. */
    commandInput:
      maybePrompt && !approvalDock ? (
        <ShellPromptNotice prompt={maybePrompt} onOpen={() => setOpenedPrompt(maybePrompt.promptId)} />
      ) : null,
    questionCard,
    /** The question that waits here for the user, the conversation's own or a handed-off session's; '' without one. */
    questionId: dismissQuestion ? pendingApprovalId : (relay?.id ?? ''),
    dismissQuestion,
    answerQuestion,
    /** The composer's placeholder while a message would answer a question. */
    answerHint,
    /** The handed-off session's question the composer answers, if any. */
    relay,
    wrapSubmit,
    retiredApproval,
    answeredElsewhere,
    shellPromptFlash,
    viewerDevice,
  };
}

function retiredOutcomeIcon(outcome: { expired?: boolean; approved?: boolean }) {
  if (outcome.expired) return 'clock';
  return outcome.approved ? 'check' : 'close-small';
}

/** What the island says an approval came to; '' when it says nothing. */
function retiredOutcomeText({ approval, outcome }: RetiredApproval): string {
  if (outcome.expired) return t('Expired');
  const { device } = outcome;
  if (approvalCardModel(approval).signIn) {
    // A sign-in's secret refused on another device may go on there as a takeover of its page.
    if (device && approval.kind === 'secret' && !outcome.approved) return '';
    if (device)
      return outcome.approved ? t('Done on {{device}}', { device }) : t('Cancelled on {{device}}', { device });
    return outcome.approved ? t('Done') : t('Cancelled');
  }
  if (device)
    return outcome.approved ? t('Allowed from {{device}}', { device }) : t('Denied from {{device}}', { device });
  return outcome.approved ? t('Allowed') : t('Denied');
}

/** The island's one-shot notice: an approval settled on another device wins
 *  over this device's own refused answer. */
export function conversationIslandFlash(
  retiredApproval: RetiredApproval | null,
  answeredElsewhere: AnsweredElsewhere | null,
  viewerDevice: string | null
): ComposerIslandFlash | null {
  if (
    retiredApproval &&
    retiredApproval.approval.kind !== 'question' &&
    (!retiredApproval.outcome.device || isOtherDevice(retiredApproval.outcome.device, viewerDevice))
  ) {
    const { approval, outcome } = retiredApproval;
    const result = retiredOutcomeText(retiredApproval);
    if (!result) return null;
    return {
      key: `retired:${approvalInstanceKey(approval.id)}`,
      text: `${approvalRecordLabel(approval)} · ${result}`,
      icon: retiredOutcomeIcon(outcome),
    };
  }
  if (answeredElsewhere) {
    // Named like a retired approval: whenever another device than this one answered (prompt rows never say who did).
    return {
      key: `elsewhere:${answeredElsewhere.id}`,
      text: isOtherDevice(answeredElsewhere.device, viewerDevice)
        ? `${t('Resolved on another device')} · ${t('from {{device}}', { device: answeredElsewhere.device })}`
        : t('Resolved on another device'),
    };
  }
  return null;
}

import type { useConversationComposerActions } from './conversation-support';
import type { ConversationView } from './desktop-snapshot-store';
import type { TranscriptItem } from './desktop-types';
import { conversationIslandFlash, type useConversationApprovals } from './use-conversation-approvals';
import { useConversationQuotaCard } from './use-conversation-quota-card';

export type ConversationIsland = ReturnType<typeof useConversationIsland>;

/** Everything the composer dock shows around the island besides the goal:
 *  the one-shot flash, the waiting quota resume and the quota card above the
 *  composer. */
export function useConversationIsland({
  approvals,
  draftMode,
  snapshot,
  routeSnapshot,
  settledItems,
  settledTurnKeys,
  pendingPromptCount,
  actions,
}: {
  approvals: ReturnType<typeof useConversationApprovals>;
  draftMode: boolean;
  snapshot: ConversationView;
  routeSnapshot: ConversationView;
  settledItems: TranscriptItem[];
  settledTurnKeys: string[];
  pendingPromptCount: number;
  actions: ReturnType<typeof useConversationComposerActions>;
}) {
  const { quotaCard, quotaResume } = useConversationQuotaCard({
    draftMode,
    snapshot,
    sessionId: String(routeSnapshot.sessionId || ''),
    // A model switch on a stopped chat is held in pendingRoute until the next turn starts,
    // so provider/model reflect the chosen route while sessionProvider/sessionModel still hold the stopped turn's.
    chatProvider: String(routeSnapshot.provider || routeSnapshot.sessionProvider || ''),
    chatModel: String(routeSnapshot.model || routeSnapshot.sessionModel || ''),
    chatAccount: String(routeSnapshot.accountPin || ''),
    settledItems,
    settledTurnKeys,
    pendingPromptCount,
    invokeResult: actions.composerInvokeResult,
  });
  // The pending approval docks in the island above the composer; its record
  // after another device answered stays in the transcript.
  const { answerQuestion, answerHint, retiredApproval, answeredElsewhere, viewerDevice } = approvals;
  return {
    approval: approvals.approvalDock,
    question: approvals.questionId,
    answerQuestion,
    answerHint,
    wrapSubmit: approvals.wrapSubmit,
    islandFlash: conversationIslandFlash(retiredApproval, answeredElsewhere, viewerDevice),
    quotaCard,
    quotaResume,
  };
}

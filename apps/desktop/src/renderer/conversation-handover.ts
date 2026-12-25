// A conversation leaving this window for another, and coming to it. The core holds the conversation itself: its messages, a
// running reply, the queue, the model, the open requests. What is only here goes along: the unsent message, the reader's
// place, what the reader opened, and the answers begun.
import type { SeparateHandover } from '../shared/separate-window';
import { type ComposerHandover, carriedChip, lendComposer, returnComposer } from './composer-handover';
import { adoptComposerSkill, composerSkillOf } from './composer-skill';
import {
  adoptSubmissionIds,
  appliedPromptRestores,
  ownSubmissionIdsNow,
  rejectComposerSubmissionRecovery,
  retainComposerSubmissionRecovery,
  sendingPromptsFor,
  takeRejectedSessionRecoveries,
} from './composer-draft';
import { adoptHandedOver, handedOverOf } from './conversation-handed-over';
import { adoptReplyQuotes, heldReplyQuotes } from './reply-quotes';
import { requestReaderReturn } from './transcript-jump';
import { type ReaderPlace, readerPlaceNow } from './transcript-list-reader-place';
import { TOOL_DISCLOSURES, toolDisclosuresOf } from './transcript-tool-ui';
import { transcriptRowNamespace } from './transcript-virtual-cache';
import { adoptVisualizeFeedback, visualizeFeedbackFor, visualizeFeedbackPending } from './visualize-feedback-store';

type Refused = ReturnType<typeof takeRejectedSessionRecoveries>[number];

export interface ConversationHandover {
  /** Names this one handover: a page reloaded in its window is given the same one again. */
  id: string;
  message: ComposerHandover;
  skill: string;
  quotes: ReturnType<typeof heldReplyQuotes>;
  feedback: ReturnType<typeof visualizeFeedbackFor>;
  /** Null for a reader who follows the end. */
  place: ReaderPlace | null;
  parts: [string, unknown][];
  submissionIds: string[];
  promptRestores: { offer?: string; reply?: string } | null;
  /** Sends the core refused whose content the conversation has not shown again. */
  refused: Refused[];
}

const NO_QUOTES = { passages: [], words: [] };
const NO_FEEDBACK = { pins: [], choices: [], tweaks: [] };

/** Everything of the conversation only this window holds, taken out of it. A message on its way is waited for: refused, it
 *  goes along as unsent. */
export async function collectConversation(sessionId: string): Promise<SeparateHandover> {
  const disclosures = toolDisclosuresOf(sessionId);
  const carried = {
    id: globalThis.crypto.randomUUID(),
    skill: composerSkillOf(sessionId),
    quotes: heldReplyQuotes(sessionId),
    feedback: visualizeFeedbackFor(sessionId),
    place: readerPlaceNow(sessionId),
    parts: [...handedOverOf(sessionId), ...(disclosures.length ? [[TOOL_DISCLOSURES, disclosures]] : [])] as [
      string,
      unknown,
    ][],
    submissionIds: ownSubmissionIdsNow(),
    promptRestores: appliedPromptRestores.get(sessionId) ?? null,
  };
  const sending = sendingPromptsFor(sessionId).map(({ result }) => result);
  const message = lendComposer(sessionId);
  adoptComposerSkill(sessionId, '');
  if (carried.quotes.passages.length) adoptReplyQuotes(sessionId, NO_QUOTES);
  if (visualizeFeedbackPending(carried.feedback)) adoptVisualizeFeedback(sessionId, NO_FEEDBACK);
  await Promise.allSettled(sending);
  // The composer that sent them records their refusal after the answer, in the same task.
  await new Promise((resolve) => setTimeout(resolve));
  const refused = await Promise.all(
    takeRejectedSessionRecoveries(sessionId).map(async (recovery) => ({
      ...recovery,
      attachments: (await Promise.all(recovery.attachments.map(carriedChip))).filter((chip) => chip !== null),
    }))
  );
  return { ...carried, message: await message, refused } satisfies ConversationHandover;
}

function isConversationHandover(value: SeparateHandover | undefined): value is SeparateHandover & ConversationHandover {
  return typeof value?.id === 'string' && typeof value.message === 'object' && value.message !== null;
}

/** Puts a conversation's own state where it is read as the conversation is shown. Called before it is. A handover without
 *  any (its window ended by itself) leaves what that window stored. */
export function restoreConversation(sessionId: string, handover: SeparateHandover | undefined): void {
  if (!isConversationHandover(handover)) {
    returnComposer(sessionId, undefined);
    return;
  }
  adoptSubmissionIds(handover.submissionIds);
  if (handover.promptRestores) appliedPromptRestores.set(sessionId, handover.promptRestores);
  adoptComposerSkill(sessionId, handover.skill);
  adoptReplyQuotes(sessionId, handover.quotes);
  adoptVisualizeFeedback(sessionId, handover.feedback);
  adoptHandedOver(sessionId, handover.parts);
  returnComposer(sessionId, handover.message);
  for (const { id, text, attachments } of handover.refused) {
    retainComposerSubmissionRecovery({ id, scope: transcriptRowNamespace(sessionId), text, attachments }, sessionId);
    rejectComposerSubmissionRecovery(id);
  }
  if (handover.place) requestReaderReturn(sessionId, handover.place);
}

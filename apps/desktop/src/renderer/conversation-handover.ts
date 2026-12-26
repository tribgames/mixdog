// A conversation leaving this window for another, and coming to it. The core holds the conversation itself: its messages, a
// running reply, the queue, the model, the open requests. What is only here goes along: the unsent message, what still
// loads or sends or is spoken for it, the side question, the reader's place, what the reader opened, and the answers begun.
import type { SeparateHandover } from '../shared/separate-window';
import { registerSentAttachments, sentAttachmentData } from './attachment-menu';
import { arriveSideChat, leaveSideChat } from './btw-side-question';
import { type ComposerHandover, arrivedChip, carriedChip, lendComposer, returnComposer } from './composer-handover';
import { adoptComposerSkill, composerSkillOf } from './composer-skill';
import { composerSubmitErrorText } from './composer-submit-error';
import {
  adoptSubmissionIds,
  appliedPromptRestores,
  ownSubmissionIdsNow,
  rejectComposerSubmissionRecovery,
  resolveComposerSubmissionRecovery,
  retainComposerSubmissionRecovery,
  type SendingSubmission,
  storeLentDraft,
  takeRejectedSessionRecoveries,
  takeSendingSubmissions,
  trackSendingPrompt,
} from './composer-draft';
import { adoptHandedOver, handedOverOf } from './conversation-handed-over';
import { showErrorToast } from './desktop-toasts';
import { t } from './i18n';
import { sessionUndoState, updateSessionUndo } from './message-undo';
import { adoptReplyQuotes, heldReplyQuotes, restoreReplyQuotes } from './reply-quotes';
import { requestReaderReturn } from './transcript-jump';
import { type ReaderPlace, readerPlaceNow } from './transcript-list-reader-place';
import { TOOL_DISCLOSURES, toolDisclosuresOf } from './transcript-tool-ui';
import { transcriptRowNamespace } from './transcript-virtual-cache';
import { chosenWorkOf, chooseWork, forgetChosenWork, openedWorkOf, setOpenedWork } from './working-line';
import { arriveTakes, leaveTakes } from './use-composer-dictation';
import { stoppedSubmission } from './use-composer-submission';
import {
  adoptVisualizeFeedback,
  consumeVisualizeFeedback,
  restoreVisualizeFeedback,
  visualizeFeedbackFor,
  visualizeFeedbackPending,
} from './visualize-feedback-store';

type Chips = Awaited<ReturnType<typeof carriedChip>>[];
type Refused = { id: string; text: string; attachments: Chips };
type Sending = Omit<SendingSubmission, 'attachments'> & { attachments: Chips };

export interface ConversationHandover {
  /** Names this one handover (`spendHandover`). */
  id: string;
  message: ComposerHandover;
  skill: string;
  quotes: ReturnType<typeof heldReplyQuotes>;
  feedback: ReturnType<typeof visualizeFeedbackFor>;
  /** Null for a reader who follows the end. */
  place: ReaderPlace | null;
  parts: [string, unknown][];
  /** The turn whose work the reader has open over its line. */
  openedWork: string;
  /** The stretches of its turns' work the reader opened or shut (working-line.ts). */
  chosenWork?: [string, boolean][];
  submissionIds: string[];
  promptRestores: { offer?: string; reply?: string } | null;
  /** Sends the core refused whose content the conversation has not shown again. */
  refused: Refused[];
  /** Sends the core has not answered. */
  sending: Sending[];
  spoken: Awaited<ReturnType<typeof leaveTakes>>;
  sideChat: Awaited<ReturnType<typeof leaveSideChat>>;
  /** The prompt an undo handed back that waits beside the editor. */
  undoOffer: ReturnType<typeof sessionUndoState>['offer'] | null;
  /** What the last undo or fork said. */
  undoFailure: ReturnType<typeof sessionUndoState>['failure'] | null;
}

const NO_QUOTES = { passages: [], words: [] };
const NO_FEEDBACK = { pins: [], choices: [], tweaks: [] };

const withCarriedChips = <T extends { attachments: Parameters<typeof carriedChip>[0][] }>(sends: readonly T[]) =>
  Promise.all(
    sends.map(async (send) => ({ ...send, attachments: await Promise.all(send.attachments.map(carriedChip)) }))
  );

/** Everything of the conversation only this window holds, taken out of it. It waits for nothing the core or the reader
 *  still has to do: main lets a window go that takes long to answer. */
export async function collectConversation(sessionId: string): Promise<SeparateHandover> {
  const sending = takeSendingSubmissions(sessionId);
  for (const { beside } of sending) {
    // They are the message's on its way, and come back only with its refusal.
    if (beside && visualizeFeedbackPending(beside.feedback)) consumeVisualizeFeedback(sessionId, beside.feedback);
    if (beside?.skill && composerSkillOf(sessionId) === beside.skill) adoptComposerSkill(sessionId, '');
  }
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
    openedWork: openedWorkOf(sessionId),
    chosenWork: chosenWorkOf(sessionId),
    submissionIds: ownSubmissionIdsNow(),
    promptRestores: appliedPromptRestores.get(sessionId) ?? null,
    undoOffer: sessionUndoState(sessionId).offer ?? null,
    undoFailure: sessionUndoState(sessionId).failure ?? null,
  };
  const spoken = leaveTakes(sessionId);
  const message = lendComposer(sessionId);
  const sideChat = leaveSideChat(sessionId);
  adoptComposerSkill(sessionId, '');
  if (carried.quotes.passages.length) adoptReplyQuotes(sessionId, NO_QUOTES);
  if (visualizeFeedbackPending(carried.feedback)) adoptVisualizeFeedback(sessionId, NO_FEEDBACK);
  if (carried.undoOffer) updateSessionUndo(sessionId, { offer: undefined });
  return {
    ...carried,
    refused: await withCarriedChips(takeRejectedSessionRecoveries(sessionId)),
    sending: await withCarriedChips(sending),
    sideChat: await sideChat,
    spoken: await spoken,
    message: await message,
  } satisfies ConversationHandover;
}

function isConversationHandover(value: SeparateHandover | undefined): value is SeparateHandover & ConversationHandover {
  return typeof value?.id === 'string' && typeof value.message === 'object' && value.message !== null;
}

function retain(sessionId: string, { id, text, attachments }: Refused, sending?: Sending): void {
  const scope = transcriptRowNamespace(sessionId);
  retainComposerSubmissionRecovery(
    {
      id,
      scope,
      text,
      attachments: attachments.map(arrivedChip),
      ...(sending ? { beside: sending.beside, resumed: true } : {}),
    },
    sessionId
  );
}

/** Hears the core's answer to a send from the window the conversation was in, by sending it under the same id: the core
 *  runs one id once. */
function resumeSending(sessionId: string, sending: Sending): void {
  const { id, prompt, content, options, beside } = sending;
  retain(sessionId, sending, sending);
  registerSentAttachments(id, sentAttachmentData(sending.attachments));
  const result = window.mixdogDesktop.submitToSession(sessionId, content, options);
  trackSendingPrompt({ prompt, content, options }, result);
  const giveBack = (told: string) => {
    // Gone on to another window meanwhile, it is that one's.
    if (!rejectComposerSubmissionRecovery(id, true)) return;
    if (beside?.quotes.length) restoreReplyQuotes(sessionId, beside.quotes);
    if (beside && visualizeFeedbackPending(beside.feedback)) restoreVisualizeFeedback(sessionId, beside.feedback);
    if (beside?.skill && !composerSkillOf(sessionId)) adoptComposerSkill(sessionId, beside.skill);
    showErrorToast(told);
  };
  void result.then(
    (accepted) =>
      accepted === true
        ? resolveComposerSubmissionRecovery(id)
        : giveBack(t('The message was not sent. It has been kept for retry.')),
    (error) =>
      stoppedSubmission(error) ? resolveComposerSubmissionRecovery(id) : giveBack(composerSubmitErrorText(error))
  );
}

const SPENT_KEY = 'mixdog.spent-conversation-handovers';
const SPENT_KEPT = 50;

function spentHandovers(): string[] {
  try {
    const stored: unknown = JSON.parse(localStorage.getItem(SPENT_KEY) ?? '[]');
    return Array.isArray(stored) ? stored.map(String) : [];
  } catch {
    return [];
  }
}

/** A message went out from what this handover brought. Main gives the same one again to a page that starts over after a
 *  crash, and to the main window when its window ends without giving a newer: it would offer the message a second time. */
export function spendHandover(id: string): void {
  const spent = spentHandovers();
  if (!id || spent.includes(id)) return;
  try {
    localStorage.setItem(SPENT_KEY, JSON.stringify([...spent, id].slice(-SPENT_KEPT)));
  } catch {
    // Storage full or blocked: an unexpected end of the window then brings the draft back as it came.
  }
}

/** The conversation's window was closed: of what it had, the text outlives the app, as that of this window's own composers. */
export function storeClosedConversation(sessionId: string, handover: SeparateHandover): void {
  if (isConversationHandover(handover) && !spentHandovers().includes(handover.id))
    storeLentDraft(sessionId, handover.message.text);
}

/** Puts a conversation's own state where it is read as the conversation is shown. Called before it is. A handover without
 *  any (its window ended by itself) leaves what that window stored. */
export function restoreConversation(sessionId: string, handover: SeparateHandover | undefined): void {
  if (!isConversationHandover(handover) || spentHandovers().includes(handover.id)) {
    returnComposer(sessionId, undefined);
    return;
  }
  adoptSubmissionIds(handover.submissionIds);
  if (handover.promptRestores) appliedPromptRestores.set(sessionId, handover.promptRestores);
  adoptComposerSkill(sessionId, handover.skill);
  adoptReplyQuotes(sessionId, handover.quotes);
  adoptVisualizeFeedback(sessionId, handover.feedback);
  adoptHandedOver(sessionId, handover.parts);
  setOpenedWork(sessionId, handover.openedWork);
  forgetChosenWork(sessionId);
  chooseWork(handover.chosenWork ?? []);
  if (handover.undoOffer) updateSessionUndo(sessionId, { offer: handover.undoOffer });
  if (handover.undoFailure) updateSessionUndo(sessionId, { failure: handover.undoFailure });
  returnComposer(sessionId, handover.message);
  for (const refused of handover.refused) {
    retain(sessionId, refused);
    rejectComposerSubmissionRecovery(refused.id);
  }
  for (const sending of handover.sending) resumeSending(sessionId, sending);
  arriveTakes(sessionId, handover.spoken);
  arriveSideChat(sessionId, handover.sideChat);
  if (handover.place) requestReaderReturn(sessionId, handover.place);
}

import type { ConversationProps } from './conversation-pane-props';
import type { TranscriptItem } from './desktop-types';
import { t } from './i18n';
import { turnPromptText, turnSampledOutput } from './transcript-rows';

export async function resumeFailedTurn(sessionId: string, turnKey: string): Promise<boolean> {
  const result = await window.mixdogDesktop.invokeCapability({
    capability: 'retryFailedTurn',
    sessionId,
    args: [sessionId, turnKey],
  });
  if (result.value !== true) {
    throw new Error(t('Unable to resume this turn. Check its status or send a new message.'));
  }
  return true;
}

export function useConversationRetry(
  settledItems: TranscriptItem[],
  settledTurnKeys: string[],
  submit: ConversationProps['submit'],
  resumeTurn: (turnKey: string) => Promise<boolean | undefined>
) {
  const retryTurn = async (turnKey: string): Promise<boolean> => {
    const text = turnPromptText(settledItems, settledTurnKeys, turnKey);
    // A continuation can fail again without a new visible prompt. Only the latest attempt is resumable.
    if (!text || turnSampledOutput(settledItems, settledTurnKeys, turnKey)) return (await resumeTurn(turnKey)) === true;
    return (await submit(text, { retryFailedTurn: true })) === true;
  };
  return { retryTurn };
}

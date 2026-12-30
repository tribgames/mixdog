import { SquareTerminal } from 'lucide-react';
import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import type { ShellPrompt, ShellPromptAction } from '../../../../packages/protocol/src/index.ts';
import { useApprovalDecision } from './ApprovalCard';
import {
  type ApprovalButton,
  ApprovalOwnWords,
  ApprovalPrompt,
  ApprovalRaw,
  ApprovalWayButton,
  ApprovalWords,
  spelled,
} from './approval-prompt';
import { nextComposerSubmissionId } from './composer-draft';
import { ComposerNotice, ComposerNoticeButton } from './ComposerNotice';
import { useConversationReleaseHold } from './conversation-release';
import { t } from './i18n';
import { usePhoneSurfaceMarked } from './mobile-surface';
import { useOwnWords } from './own-words';
import { ownedFocus } from './own-scroll-writes';
import { useSessionTitle } from './session-glance-store';
import { replyToShellPrompt, type ShellPromptReply } from './shell-prompts';
import { useSurfaceActive } from './surface-activity';
import { PrivateField } from './ui/fields';

/** What is typed for the command. A value is never React state: the field holds it until `send` reads it once, and a private
 *  one is cleared as it is sent, as the conversation is left and as the card goes. */
function useAnswerField(hidden: boolean) {
  const ref = useRef<HTMLInputElement | null>(null);
  const clear = useCallback(() => {
    if (ref.current) ref.current.value = '';
  }, []);
  const shown = useSurfaceActive();
  useEffect(() => {
    if (!shown && hidden) clear();
  }, [shown, hidden, clear]);
  useLayoutEffect(() => {
    const field = ref.current;
    return () => {
      if (field) field.value = '';
    };
  }, []);
  useConversationReleaseHold(() => Boolean(ref.current?.value));
  return { ref, clear };
}

function promptTitle({ interactive, kind }: ShellPrompt, elsewhere: boolean): string {
  if (!interactive) return t('Command waiting for input');
  if (elsewhere) return t('Enter it on your PC');
  if (kind === 'password') return t('Enter the password');
  if (kind === 'code') return t('Enter the verification code');
  return kind === 'yesNo' ? t('Answer yes or no') : t("Answer the command's question");
}

/** The two words a `yesNo` question names in its brackets, as it spells them: that is what each button types. */
const yesNoWords = (question: string): string[] =>
  /[[(]\s*(y\w*)\s*[/,|]\s*(n\w*)\s*[)\]]/i.exec(question)?.slice(1) ?? [];

const LISTED_ANSWER = /^\W*(?:\d{1,2}|[a-z])[\])}.:]\s/i;

/** The answers the program lists right over its question ("1) React"). */
function listedAnswers(output: readonly string[]): readonly string[] {
  const other = output.findLastIndex((line) => !LISTED_ANSWER.test(line));
  return output.slice(other + 1);
}

/** What the command is for in its agent's words, or its first line. */
const purpose = ({ description, command }: ShellPrompt): string => description || command.trim().split('\n', 1)[0];

function fieldName(kind: ShellPrompt['kind'], hidden: boolean): string {
  if (kind === 'password') return t('Password');
  if (kind === 'code') return t('Verification code');
  return hidden ? t('Private answer') : t('Answer');
}

export function ShellPromptCard({
  prompt,
  output,
  queue,
  agentMode = false,
  hostSessionId,
}: {
  prompt: ShellPrompt;
  output: readonly string[];
  queue?: string;
  agentMode?: boolean;
  hostSessionId: string;
}) {
  const { promptId, kind, interactive } = prompt;
  const questionId = useId();
  const phone = usePhoneSurfaceMarked();
  const secret = kind === 'password' || kind === 'code';
  const lockable = Boolean(window.mixdogDesktop?.provideShellPromptSecret);
  const elsewhere = interactive && secret && !lockable;
  const [locked, setLocked] = useState(false);
  const hidden = secret || locked;
  const field = useAnswerField(hidden);
  const own = useOwnWords(hostSessionId, promptId);
  const reply = async (given: ShellPromptReply | { words: string }): Promise<unknown> => {
    try {
      if (!('words' in given)) return await replyToShellPrompt(promptId, given);
      // Words that answer no question go to the agent as any message does, and the question is put away.
      const { mixdogDesktop } = window;
      const sent = await mixdogDesktop.submitToSession(hostSessionId, given.words, { id: nextComposerSubmissionId() });
      if (!sent) throw new Error('The message was not taken.');
      own.set('');
      return await replyToShellPrompt(promptId, { act: 'dismiss' });
    } catch (error) {
      if ('act' in given) throw error;
      decision.setError({ summary: t('Input was not sent.'), error });
      return 'unconfirmed';
    }
  };
  const decision = useApprovalDecision(promptId, reply, null);
  const { decide, resolving, error } = decision;
  const act = (action: ShellPromptAction) => () => void decide({ act: action });
  const answer = (text: string) => () => void decide({ answer: text });
  const send = () => {
    const value = field.ref.current?.value ?? '';
    if (!hidden) return void decide({ answer: value });
    field.clear();
    void decide({ secret: value });
  };

  const asksField = interactive && !elsewhere && (secret || kind === 'text');
  const buttons: ApprovalButton[] = [];
  if (!interactive) {
    if (prompt.canRunInteractively)
      buttons.push({ label: t('Run again'), tone: 'primary', onClick: act('runInteractively') });
  } else if (kind === 'yesNo') {
    const [yes, no] = yesNoWords(prompt.question);
    buttons.push({ label: t('No'), onClick: answer(no) }, { label: t('Yes'), tone: 'primary', onClick: answer(yes) });
  } else if (kind === 'key') buttons.push({ label: t('Continue'), tone: 'primary', onClick: answer('') });
  else if (asksField) buttons.push({ label: t('Enter'), tone: 'primary', onClick: send });

  const other = prompt.originThreadId && prompt.originThreadId !== hostSessionId ? prompt.originThreadId : '';
  const requester = useSessionTitle(other, t('Session'));
  const answers = listedAnswers(output);
  const name = fieldName(kind, hidden);
  return (
    <ApprovalPrompt
      title={promptTitle(prompt, elsewhere)}
      icon={<SquareTerminal />}
      describedBy={questionId}
      requester={other ? requester : undefined}
      sessionLink={other ? { sessionId: other, label: t('Open session') } : null}
      queue={queue}
      onClose={act('dismiss')}
      buttons={buttons}
      own={own}
      onSend={(words) => void decide({ words })}
      focus={interactive && (kind === 'yesNo' || kind === 'key') ? 'primary' : 'card'}
      enterAllows
      error={error}
      busy={resolving}
      kind="terminal"
      agentMode={agentMode}
    >
      <p className={prompt.description ? 'approval-text' : 'approval-quiet'}>{spelled(purpose(prompt))}</p>
      <ApprovalWords form="mono" className="shell-prompt-question">
        <pre id={questionId} className="approval-detail">
          {spelled([...answers, prompt.question].join('\n'))}
        </pre>
      </ApprovalWords>
      {!interactive && (
        <p className="approval-note">
          {t("It can't take an answer as it runs now.")}
          {prompt.canRunInteractively && ` ${t('Run again, and it asks here.')}`}
        </p>
      )}
      {asksField && (
        <div className="approval-controls" data-code={kind === 'code' || undefined}>
          <PrivateField
            ref={field.ref}
            // A phone's keyboard waits for a tap.
            data-initial={phone ? undefined : ''}
            inputMode={kind === 'code' ? 'numeric' : undefined}
            autoComplete={kind === 'code' ? 'one-time-code' : 'off'}
            // Not disabled: it keeps the keyboard for another try.
            readOnly={resolving}
            label={name}
            placeholder={name}
            spellCheck={false}
            hidden={hidden}
            lockHint={`${t('Private')} · ${t('Goes to this command only')}`}
            locked={secret}
            onLock={
              lockable
                ? () => {
                    setLocked(!locked);
                    ownedFocus(field.ref.current);
                  }
                : undefined
            }
          />
        </div>
      )}
      {asksField && hidden && (
        <p className="approval-note">{t('Goes to this command only and stays out of the conversation')}</p>
      )}
      <ApprovalRaw
        label={t('Command and recent output')}
        text={[prompt.cwd, prompt.command, ...(output.length > 0 ? ['', ...output] : [])].join('\n')}
        beside={<ApprovalWayButton label={t('Stop command')} disabled={resolving} onClick={act('stop')} />}
      />
      <ApprovalOwnWords besideValue={asksField} />
    </ApprovalPrompt>
  );
}

/** A command that may be asking, told over the composer, which goes on taking messages; its card comes up on a press. */
export function ShellPromptNotice({ prompt, onOpen }: { prompt: ShellPrompt; onOpen(): void }) {
  const textId = useId();
  const inline = usePhoneSurfaceMarked();
  const heading = t('May be waiting for input');
  const words = spelled(purpose(prompt));
  return (
    <ComposerNotice
      className="composer-command-card"
      inline={inline}
      aria-label={heading}
      title={words}
      heading={heading}
      guide={words}
      textId={textId}
    >
      <ComposerNoticeButton icon="shell-prompt" aria-describedby={textId} onClick={onOpen}>
        {t('View')}
      </ComposerNoticeButton>
    </ComposerNotice>
  );
}

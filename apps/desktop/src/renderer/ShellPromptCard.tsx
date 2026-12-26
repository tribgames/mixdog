import { Lock, LockOpen, SquareTerminal } from 'lucide-react';
import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import type { ShellPrompt, ShellPromptAction } from '../../../../packages/protocol/src/index.ts';
import { useApprovalDecision } from './ApprovalCard';
import { type ApprovalButton, ApprovalPrompt, ApprovalTop, ApprovalWords, spelled } from './approval-prompt';
import { useConversationReleaseHold } from './conversation-release';
import { t } from './i18n';
import { usePhoneSurfaceMarked } from './mobile-surface';
import { ownedFocus } from './own-scroll-writes';
import { useSessionTitle } from './session-glance-store';
import { replyToShellPrompt, type ShellPromptOutput, type ShellPromptReply } from './shell-prompts';
import { useSurfaceActive } from './surface-activity';

/** The longest answer the core takes. */
const LONGEST_ANSWER = 4_096;

const canKeepPrivate = () => typeof window.mixdogDesktop?.provideShellPromptSecret === 'function';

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

/** The question without its end, which the field or the buttons stand for: "[y/n]", the colon. */
const askedWords = (question: string): string =>
  question.replace(/\s*(?:[([]\s*y(?:es)?\s*[/,|]\s*no?\s*[)\]])?\s*[:：]?$/i, '') || question;

function fieldName({ kind, digits }: ShellPrompt, hidden: boolean): string {
  if (kind === 'password') return t('Password');
  if (kind === 'code') return digits ? t('Verification code, {{n}} digits', { n: digits }) : t('Verification code');
  return hidden ? t('Private answer') : t('Answer');
}

/** A running command that waits for the person, in the approval card's place and shape. */
export function ShellPromptCard({
  prompt,
  output,
  queue,
  agentMode = false,
  hostSessionId,
}: {
  prompt: ShellPrompt;
  output: ShellPromptOutput;
  queue?: string;
  agentMode?: boolean;
  hostSessionId: string;
}) {
  const { promptId, kind, interactive, digits = 0 } = prompt;
  const questionId = useId();
  const phone = usePhoneSurfaceMarked();
  const secret = kind === 'password' || kind === 'code';
  const lockable = canKeepPrivate();
  const elsewhere = interactive && secret && !lockable;
  const [locked, setLocked] = useState(false);
  const hidden = secret || locked;
  const field = useAnswerField(hidden);
  const reply = async (given: ShellPromptReply): Promise<unknown> => {
    try {
      return await replyToShellPrompt(promptId, given);
    } catch (error) {
      if ('act' in given) throw error;
      decision.setError({ summary: t('Input was not sent.'), error });
      return 'unconfirmed';
    }
  };
  const decision = useApprovalDecision(promptId, reply, null);
  const { decide, resolving, resolvingRef, error } = decision;
  const act = (action: ShellPromptAction) => () => void decide({ act: action });
  const answer = (text: string) => () => void decide({ answer: text });
  const send = () => {
    const input = field.ref.current;
    if (!input || resolvingRef.current) return;
    const { value } = input;
    // An empty line is an answer (the program's own default), but no password and no half of a code.
    if ((hidden && !value) || value.length < digits) return void ownedFocus(input);
    if (!hidden) return void decide({ answer: value });
    field.clear();
    void decide({ secret: value });
  };

  const stop: ApprovalButton = { label: t('Stop command'), onClick: act('stop') };
  const close: ApprovalButton = { label: t('Close'), deny: true, onClick: act('dismiss') };
  const asksField = interactive && !elsewhere && (secret || (kind === 'text' && !output.choices.length));
  let buttons: ApprovalButton[] = [stop, close];
  if (!interactive) {
    if (prompt.canRunInteractively)
      buttons.push({ label: t('Run again'), tone: 'primary', onClick: act('runInteractively') });
  } else if (kind === 'yesNo') {
    buttons = [
      stop,
      { label: t('No'), deny: true, onClick: answer('n') },
      { label: t('Yes'), tone: 'primary', onClick: answer('y') },
    ];
  } else if (kind === 'key') buttons.push({ label: t('Continue'), tone: 'primary', onClick: answer('') });
  else if (asksField) buttons.push({ label: t('Enter'), tone: 'primary', onClick: send });
  else
    for (const choice of output.choices) buttons.push({ label: spelled(choice.label), onClick: answer(choice.answer) });

  const other = prompt.originThreadId && prompt.originThreadId !== hostSessionId ? prompt.originThreadId : '';
  const requester = useSessionTitle(other, t('Session'));
  // The promise stands first: a long command is cut at its end.
  const quiet = [secret ? t('The agent never sees this.') : '', prompt.cwd, prompt.command].filter(Boolean);
  const typed = (input: HTMLInputElement) => {
    if (!digits) return;
    const code = input.value.replace(/[^0-9A-Za-z]/g, '').slice(0, digits);
    if (code !== input.value) input.value = code;
    if (code.length === digits) send();
  };
  const name = fieldName(prompt, hidden);
  const LockMark = hidden ? Lock : LockOpen;
  return (
    <ApprovalPrompt
      title={promptTitle(prompt, elsewhere)}
      icon={<SquareTerminal />}
      describedBy={questionId}
      requester={other ? requester : undefined}
      sessionLink={other ? { sessionId: other, label: t('Open session') } : null}
      queue={queue}
      buttons={buttons}
      focus={interactive && (kind === 'yesNo' || kind === 'key') ? 'primary' : 'card'}
      enterAllows
      error={error}
      busy={resolving}
      kind="terminal"
      agentMode={agentMode}
    >
      <ApprovalTop>
        <p className="approval-quiet" title={quiet.join('\n')}>
          {spelled(quiet.join(' · '))}
        </p>
      </ApprovalTop>
      {output.lines.length > 0 && (
        <ApprovalWords form="mono">
          <pre className="approval-detail">{spelled(output.lines.join('\n'))}</pre>
        </ApprovalWords>
      )}
      <p id={questionId} className="approval-text">
        {spelled(askedWords(prompt.question))}
      </p>
      {!interactive && (
        <p className="approval-note">
          {t("It can't take an answer as it runs now.")}
          {prompt.canRunInteractively && ` ${t('Run again, and it asks here.')}`}
        </p>
      )}
      {asksField && (
        <div className="approval-controls">
          <span className="approval-control" data-code={kind === 'code' || undefined}>
            <input
              ref={field.ref}
              className="approval-secret"
              // A phone's keyboard waits for a tap.
              data-initial={phone ? undefined : ''}
              type={hidden ? 'password' : 'text'}
              inputMode={kind === 'code' ? 'numeric' : undefined}
              autoComplete={kind === 'code' ? 'one-time-code' : 'off'}
              maxLength={LONGEST_ANSWER}
              // Not disabled: it keeps the keyboard for another try.
              readOnly={resolving}
              placeholder={name}
              aria-label={name}
              aria-describedby={questionId}
              spellCheck={false}
              onInput={(event) => typed(event.currentTarget)}
            />
            {lockable && (
              <button
                type="button"
                className="approval-lock"
                aria-label={t('Private')}
                aria-pressed={hidden}
                title={`${t('Private')} · ${t('The agent never sees this.')}`}
                disabled={secret}
                onClick={() => {
                  setLocked(!locked);
                  ownedFocus(field.ref.current);
                }}
              >
                <LockMark aria-hidden="true" />
              </button>
            )}
          </span>
        </div>
      )}
    </ApprovalPrompt>
  );
}

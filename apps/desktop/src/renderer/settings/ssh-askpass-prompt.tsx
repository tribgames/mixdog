import { useCallback, useEffect, useRef, useState } from 'react';

import type { DesktopSshAskpass } from '../../shared/contract-ssh';
import { t } from '../i18n';
import { sshAskpassReply, subscribeSshAskpass } from '../connections-core-api';
import { Dialog } from '../ui/dialog';
import { PasswordField, TextField } from '../ui/fields';
import { Group, Row } from '../ui/group';

type Question = DesktopSshAskpass & { kind: 'passphrase' | 'password' | 'otp' | 'other' };

/** The questions ssh asks while a connection runs (passphrase, password, code).
 *  Shows the newest question that belongs to this window's attempt or cleanup. */
export function useSshAskpass(belongs: (attemptId: string) => boolean): {
  question: DesktopSshAskpass | null;
  answer(secret: string | null): void;
} {
  const [question, setQuestion] = useState<DesktopSshAskpass | null>(null);
  const current = useRef<DesktopSshAskpass | null>(null);
  const belongsRef = useRef(belongs);
  belongsRef.current = belongs;
  useEffect(() => {
    const unsubscribe = subscribeSshAskpass((incoming) => {
      if (!belongsRef.current(incoming.attemptId)) return;
      if (incoming.kind === 'close') {
        if (current.current?.requestId !== incoming.requestId) return;
        current.current = null;
        setQuestion(null);
        return;
      }
      current.current = incoming;
      setQuestion(incoming);
    });
    return unsubscribe;
  }, []);
  const answer = useCallback((secret: string | null) => {
    const asked = current.current;
    if (!asked) return;
    current.current = null;
    setQuestion(null);
    void sshAskpassReply(asked.attemptId, asked.requestId, secret).catch(() => undefined);
  }, []);
  return { question, answer };
}

function titleFor(kind: Question['kind']): string {
  if (kind === 'passphrase') return t('Key passphrase');
  if (kind === 'password') return t('Server password');
  if (kind === 'other') return t('Server request');
  return t('Verification code');
}

/** Asks for one secret in a dialog of its own. It is kept in memory for
 *  this connection only and never stored. Cancelling answers ssh with nothing. */
export function SshAskpassPrompt({
  question,
  name,
  onAnswer,
}: {
  question: Question;
  name: string;
  onAnswer(secret: string | null): void;
}) {
  const [value, setValue] = useState('');
  useEffect(() => {
    // The question expires in main with the same clock; the dialog follows it.
    const timer = window.setTimeout(() => onAnswer(null), question.timeoutMs);
    return () => window.clearTimeout(timer);
  }, [question, onAnswer]);
  const Secret = question.kind === 'otp' ? TextField : PasswordField;
  return (
    <Dialog
      key={question.requestId}
      size="small"
      title={titleFor(question.kind)}
      text={`${t('{{name}} asks for it to sign in.', { name })} ${t('It is used for this connection only and is not saved.')}`}
      mustAnswer
      onClose={() => onAnswer(null)}
      onSubmit={() => onAnswer(value)}
      main={{ label: t('Continue') }}
    >
      <div className="conn-stack">
        {(question.kind === 'otp' || question.kind === 'other') && question.host && (
          <p className="conn-note">{t('Request from {{host}}:', { host: question.host })}</p>
        )}
        <p className="conn-note conn-note--raw">{question.prompt.trim()}</p>
      </div>
      <Group>
        <Row
          title={titleFor(question.kind)}
          titleHidden
          layout="wide"
          error={question.retry ? t('The server did not accept it. Enter it again.') : ''}
        >
          <Secret autoComplete="off" spellCheck={false} value={value} onChange={setValue} />
        </Row>
      </Group>
    </Dialog>
  );
}

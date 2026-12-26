import { useEffect, useRef, useState } from 'react';
import type { DesktopApi } from '../../shared/contract';
import {
  FEEDBACK_ATTACHMENT_MAX_BYTES,
  FEEDBACK_ATTACHMENT_MAX_COUNT,
  FEEDBACK_ATTACHMENT_MAX_TOTAL_BYTES,
  FEEDBACK_REPLY_EMAIL_PATTERN,
  normalizeFeedbackAttachments,
  type DesktopFeedbackAttachment,
  type DesktopFeedbackInput,
} from '../../shared/contract-feedback';
import { t } from '../i18n';
import { Dialog } from '../ui/dialog';
import { Entries, Entry } from '../ui/entries';
import { TextArea, TextField } from '../ui/fields';
import { Group, Row } from '../ui/group';
import { Segmented } from '../ui/segments';
import './feedback-dialog.css';

const FEEDBACK_MESSAGE_MAX = 8000;
const FEEDBACK_EMAIL_MAX = 254;

type FeedbackKind = DesktopFeedbackInput['kind'];
const FEEDBACK_KINDS: ReadonlyArray<{ value: FeedbackKind; label: string }> = [
  { value: 'bug', label: 'Bug' },
  { value: 'suggestion', label: 'Suggestion' },
  { value: 'other', label: 'Other' },
];

type Phase = 'idle' | 'pending' | 'error' | 'sent';

const IMAGE_TYPES: ReadonlyArray<DesktopFeedbackAttachment['mimeType']> = ['image/png', 'image/jpeg', 'image/webp'];
const MIB = 1024 * 1024;

interface AttachmentItem extends DesktopFeedbackAttachment {
  key: string;
  size: number;
}

function readBase64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => reject(reader.error ?? new Error(t('Read failed.')));
    reader.onload = () => {
      const result = String(reader.result);
      resolve(result.slice(result.indexOf(',') + 1));
    };
    reader.readAsDataURL(file);
  });
}

/** The picked files that fit the count and size limits next to the current attachments, and the last refusal's message. */
function acceptAttachments(
  current: readonly AttachmentItem[],
  files: readonly File[]
): { accepted: File[]; error: string } {
  const accepted: File[] = [];
  let total = current.reduce((sum, item) => sum + item.size, 0);
  let error = '';
  for (const file of files) {
    if (!IMAGE_TYPES.includes(file.type as DesktopFeedbackAttachment['mimeType'])) {
      error = t('{{name}}: only PNG, JPEG or WebP images can be attached.', { name: file.name });
    } else if (current.length + accepted.length >= FEEDBACK_ATTACHMENT_MAX_COUNT) {
      error = t('You can attach up to {{max}} images.', { max: FEEDBACK_ATTACHMENT_MAX_COUNT });
    } else if (file.size > FEEDBACK_ATTACHMENT_MAX_BYTES) {
      error = t('{{name}}: each image must be {{max}} MB or smaller.', {
        name: file.name,
        max: FEEDBACK_ATTACHMENT_MAX_BYTES / MIB,
      });
    } else if (total + file.size > FEEDBACK_ATTACHMENT_MAX_TOTAL_BYTES) {
      error = t('Images must total {{max}} MB or less.', { max: FEEDBACK_ATTACHMENT_MAX_TOTAL_BYTES / MIB });
    } else {
      accepted.push(file);
      total += file.size;
    }
  }
  return { accepted, error };
}

function validateFeedbackFields(message: string, email: string) {
  const trimmedMessage = message.trim();
  const trimmedEmail = email.trim();
  let messageError = '';
  if (!trimmedMessage) messageError = t('Enter a message.');
  else if (trimmedMessage.length > FEEDBACK_MESSAGE_MAX) {
    messageError = t('Message must be {{max}} characters or fewer.', { max: FEEDBACK_MESSAGE_MAX });
  }
  let emailError = '';
  if (!trimmedEmail) emailError = t('Enter an email address so we can reply.');
  else if (trimmedEmail.length > FEEDBACK_EMAIL_MAX || !FEEDBACK_REPLY_EMAIL_PATTERN.test(trimmedEmail)) {
    emailError = t('Enter a valid email address.');
  }
  return { trimmedMessage, trimmedEmail, messageError, emailError };
}

function useFeedbackAttachments(pendingRef: { readonly current: boolean }, mountedRef: { readonly current: boolean }) {
  const fileRef = useRef<HTMLInputElement>(null);
  const attachmentsRef = useRef<AttachmentItem[]>([]);
  const readingRef = useRef(false);
  const [attachments, setAttachments] = useState<AttachmentItem[]>([]);
  const [reading, setReading] = useState(false);
  const [attachError, setAttachError] = useState('');

  const updateAttachments = (next: AttachmentItem[]) => {
    attachmentsRef.current = next;
    setAttachments(next);
  };

  const pickFiles = async (list: FileList | null) => {
    const files = list ? Array.from(list) : [];
    if (fileRef.current) fileRef.current.value = '';
    if (!files.length || pendingRef.current || readingRef.current) return;
    const { accepted, error } = acceptAttachments(attachmentsRef.current, files);
    setAttachError(error);
    if (!accepted.length) return;
    readingRef.current = true;
    setReading(true);
    try {
      const read = await Promise.all(
        accepted.map(
          async (file): Promise<AttachmentItem> => ({
            key: crypto.randomUUID(),
            name: file.name,
            mimeType: file.type as DesktopFeedbackAttachment['mimeType'],
            data: await readBase64(file),
            size: file.size,
          })
        )
      );
      if (!mountedRef.current) return;
      const next = [...attachmentsRef.current, ...read];
      normalizeFeedbackAttachments(next.map(({ name, mimeType, data }) => ({ name, mimeType, data })));
      updateAttachments(next);
    } catch {
      if (mountedRef.current) setAttachError(t('The selected images could not be read. Try different images.'));
    } finally {
      readingRef.current = false;
      if (mountedRef.current) setReading(false);
    }
  };

  const removeAttachment = (key: string) => {
    if (pendingRef.current || readingRef.current) return;
    updateAttachments(attachmentsRef.current.filter((item) => item.key !== key));
    setAttachError('');
  };

  return {
    fileRef,
    attachmentsRef,
    readingRef,
    attachments,
    reading,
    attachError,
    pickFiles,
    removeAttachment,
  };
}

export function FeedbackDialog({
  submit,
  onClose,
}: {
  submit: DesktopApi['submitFeedback'] | undefined;
  onClose(): void;
}) {
  const [kind, setKind] = useState<FeedbackKind>('bug');
  const [message, setMessage] = useState('');
  const [email, setEmail] = useState('');
  const [phase, setPhase] = useState<Phase>('idle');
  const [attempted, setAttempted] = useState(false);
  const messageRef = useRef<HTMLTextAreaElement>(null);
  const emailRef = useRef<HTMLInputElement>(null);
  const pendingRef = useRef(false);
  const attemptRef = useRef<{ key: string; id: string } | null>(null);
  const mountedRef = useRef(true);
  const { fileRef, attachmentsRef, readingRef, attachments, reading, attachError, pickFiles, removeAttachment } =
    useFeedbackAttachments(pendingRef, mountedRef);
  const pending = phase === 'pending';
  const busy = pending || reading;
  const { trimmedMessage, trimmedEmail, messageError, emailError } = validateFeedbackFields(message, email);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const send = () => {
    if (pendingRef.current || readingRef.current || !submit) return;
    setAttempted(true);
    if (messageError) {
      messageRef.current?.focus();
      return;
    }
    if (emailError) {
      emailRef.current?.focus();
      return;
    }
    const images = attachmentsRef.current.map(({ name, mimeType, data }) => ({ name, mimeType, data }));
    const payload = {
      kind,
      message: trimmedMessage,
      replyTo: trimmedEmail,
      ...(images.length ? { attachments: images } : {}),
    };
    // An identical payload keeps its id so a retry is deduplicated; any edit
    // starts a new feedback.
    const key = JSON.stringify(payload);
    if (attemptRef.current?.key !== key) attemptRef.current = { key, id: crypto.randomUUID() };
    const input: DesktopFeedbackInput = { id: attemptRef.current.id, ...payload };
    pendingRef.current = true;
    setPhase('pending');
    void Promise.resolve()
      .then(() => submit(input))
      .then((receipt) => {
        if (receipt?.status !== 'accepted') throw new Error(t('Feedback was not accepted.'));
        // A later submission is new feedback and gets a fresh id.
        attemptRef.current = null;
        if (mountedRef.current) setPhase('sent');
      })
      .catch(() => {
        if (mountedRef.current) setPhase('error');
      })
      .finally(() => {
        pendingRef.current = false;
      });
  };

  if (phase === 'sent') {
    return (
      <Dialog
        key="sent"
        size="question"
        title={t('Feedback')}
        closeLabel={t('Close feedback')}
        onClose={onClose}
        cancel={false}
        main={{ label: t('Close'), onClick: onClose }}
      >
        <p className="settings-feedback-receipt" role="status">
          {t('Feedback received. Thank you!')}
        </p>
      </Dialog>
    );
  }
  let failure = '';
  if (!submit) failure = t('Feedback is not available in this version of the app.');
  else if (phase === 'error') failure = t('Feedback could not be sent. Your draft is kept; try again.');
  return (
    <Dialog
      key="form"
      size="small"
      title={t('Feedback')}
      closeLabel={t('Close feedback')}
      onClose={onClose}
      locked={pending}
      onSubmit={send}
      main={{ label: pending ? t('Sending…') : t('Send feedback'), busy: pending, disabled: reading || !submit }}
      error={failure}
    >
      <Group>
        <Row title={t('Type')} layout="auto">
          <Segmented<FeedbackKind>
            value={kind}
            options={FEEDBACK_KINDS.map(({ value, label }) => ({ value, label: t(label) }))}
            disabled={pending}
            onChange={setKind}
          />
        </Row>
        <Row title={t('Message')} layout="wide" error={attempted ? messageError : ''}>
          <TextArea
            ref={messageRef}
            name="message"
            rows={6}
            value={message}
            disabled={pending}
            aria-required
            placeholder={t('Describe what happened or what you would like to see.')}
            onChange={setMessage}
          />
        </Row>
        <Row title={t('Reply email')} layout="wide" error={attempted ? emailError : ''}>
          <TextField
            ref={emailRef}
            name="email"
            // The words over a refused address are the dialog's own: the browser's check would come before them.
            inputMode="email"
            value={email}
            disabled={pending}
            autoComplete="email"
            spellCheck={false}
            aria-required
            onChange={setEmail}
          />
        </Row>
        <Row title={t('Attach images')} layout="wide" error={attachError}>
          <Entries
            addLabel={reading ? t('Reading images…') : t('Add images')}
            disabled={busy || attachments.length >= FEEDBACK_ATTACHMENT_MAX_COUNT}
            onAdd={() => fileRef.current?.click()}
          >
            {attachments.map((item) => (
              <Entry
                key={item.key}
                removeLabel={t('Remove {{name}}', { name: item.name })}
                disabled={busy}
                onRemove={() => removeAttachment(item.key)}
              >
                <img className="settings-feedback-image" src={`data:${item.mimeType};base64,${item.data}`} alt="" />
                <span className="settings-feedback-image-name" title={item.name}>
                  {item.name}
                </span>
              </Entry>
            ))}
          </Entries>
          <input
            ref={fileRef}
            type="file"
            hidden
            multiple
            accept={IMAGE_TYPES.join(',')}
            aria-label={t('Attach images')}
            data-feedback-file
            onChange={(event) => void pickFiles(event.target.files)}
          />
        </Row>
      </Group>
    </Dialog>
  );
}

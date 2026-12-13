import { type RefObject, useEffect, useRef, useState } from 'react';
import { t } from '../i18n';
import { record } from '../record-utils';
import { ExtensionSection } from './extension-detail';

const DROPPED_SHOWN = 8;

const strings = (value: unknown): string[] => (Array.isArray(value) ? value.map(String) : []);

/** The lines the daemon saves: trimmed, blank ones left out. */
const enteredTerms = (text: string): string[] =>
  text
    .split('\n')
    .map((line) => line.trim())
    .filter(Boolean);

/** A list handed to `onSave`: its text and whether it landed. */
type Sent = { text: string; saved: Promise<boolean> };

/** Saves the draft's terms unless they are the saved list or already on their way: a blur, Escape and the dialog's
 *  close can each end the same edit before its save answers, and the edit is saved once. Only a save that lands stays
 *  sent; a failed one leaves the draft to the next blur or close. */
function saveDraft({
  draft,
  savedText,
  sent,
  onSave,
}: {
  draft: string;
  savedText: string;
  sent: RefObject<Sent | null>;
  onSave(terms: string[]): Promise<boolean>;
}): Sent | null {
  const terms = enteredTerms(draft);
  const text = terms.join('\n');
  if (text === savedText) return null;
  if (sent.current?.text === text) return sent.current;
  const entry: Sent = {
    text,
    saved: onSave(terms).then((saved) => {
      if (!saved && sent.current === entry) sent.current = null;
      return saved;
    }),
  };
  sent.current = entry;
  return entry;
}

/** The dictation vocabulary field: the saved terms, and how many of them the daemon's hint fit keeps (`vocabulary` of the voice status). */
export function VoiceVocabularySection({
  vocabulary,
  disabled,
  onSave,
}: {
  vocabulary: unknown;
  disabled: boolean;
  /** Resolves whether the terms were saved. */
  onSave(terms: string[]): Promise<boolean>;
}) {
  const saved = record(vocabulary);
  const savedText = strings(saved.terms).join('\n');
  const used = strings(saved.used);
  const dropped = strings(saved.dropped);
  const [draft, setDraft] = useState(savedText);
  const synced = useRef(savedText);
  useEffect(() => {
    const previous = synced.current;
    synced.current = savedText;
    // Any text the user changed, a new empty line included, is theirs until it is saved.
    setDraft((current) => (current === previous ? savedText : current));
  }, [savedText]);
  // What this edit has handed to `onSave`; typing starts a new edit.
  const sent = useRef<Sent | null>(null);
  const latest = useRef({ draft, savedText, sent, onSave });
  latest.current = { draft, savedText, sent, onSave };
  // Escape and the phone's Back close the dialog without a blur, so an unsaved draft is saved as the field goes away.
  // The close is the draft's last chance: a save of it still on its way that fails is made again.
  useEffect(
    () => () => {
      const before = sent.current;
      const entry = saveDraft(latest.current);
      if (entry && entry === before) {
        void entry.saved.then((saved) => {
          if (!saved) saveDraft(latest.current);
        });
      }
    },
    []
  );
  const total = used.length + dropped.length;
  const shown = dropped.slice(0, DROPPED_SHOWN).join(', ');
  const rest = dropped.length - DROPPED_SHOWN;
  return (
    <ExtensionSection
      title={t('Dictation vocabulary')}
      description={t(
        'Names and terms dictation often gets wrong, one per line. Top lines come first, and phone dictation uses them too.'
      )}
      dataAttributes={{ 'data-voice-vocabulary': '' }}
    >
      <div className="schedules-field voice-vocabulary-field">
        <textarea
          aria-label={t('Dictation vocabulary')}
          placeholder={t('One term per line')}
          spellCheck={false}
          value={draft}
          disabled={disabled}
          onChange={(event) => {
            sent.current = null;
            setDraft(event.currentTarget.value);
          }}
          onBlur={() => {
            saveDraft({ draft, savedText, sent, onSave });
            setDraft(enteredTerms(draft).join('\n'));
          }}
        />
      </div>
      <div className="voice-vocabulary-status" role="status" aria-live="polite">
        {!total ? (
          <span>{t('When empty, dictation works as it does now.')}</span>
        ) : !dropped.length ? (
          <span>{t('In use: all {{total}}', { total })}</span>
        ) : (
          <>
            <span>{t('In use: {{used}} of {{total}}', { used: used.length, total })}</span>
            <span>
              <b>{t('Not in use')}</b> · {rest > 0 ? `${shown} ${t('and {{n}} more', { n: rest })}` : shown}
            </span>
          </>
        )}
      </div>
    </ExtensionSection>
  );
}

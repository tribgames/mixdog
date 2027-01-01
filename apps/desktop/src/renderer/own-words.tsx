import { type KeyboardEvent, type Ref, useRef, useState } from 'react';
import { takeHandedOver, useHandedOver } from './conversation-handed-over';
import { useConversationReleaseHold } from './conversation-release';
import { t } from './i18n';
import { isImeKey } from './question-card-keys';
import { TextArea } from './ui/fields';
import { useUnsentInput } from './use-unsent-input';

/** What a person writes on a card that waits for them, kept as the card moves between windows. */
export interface OwnWords {
  text: string;
  typed: boolean;
  set(text: string): void;
  /** Its field has the focus. */
  writing: boolean;
  setWriting(writing: boolean): void;
}

export function useOwnWords(sessionId: string, id: string, open = true): OwnWords {
  const name = `words:${id}`;
  const [text, set] = useState(() => takeHandedOver<string>(sessionId, name) ?? '');
  const [writing, setWriting] = useState(false);
  const typed = open && text.trim() !== '';
  useHandedOver(sessionId, name, () => (typed ? text : undefined));
  useConversationReleaseHold(() => typed, true);
  useUnsentInput(() => typed);
  return { text, typed, set, writing: open && writing, setWriting };
}

/** The one box for the person's own words, on every card that asks. Enter answers, Shift+Enter writes a new line; what
 *  the card does with Esc and the arrow out of the box is its own. */
export function OwnWordsField({
  ref,
  value,
  onChange,
  onEnter,
  onEscape,
  onArrowUp,
  onWriting,
  besideValue = false,
  disabled,
}: {
  ref?: Ref<HTMLTextAreaElement>;
  value: string;
  onChange(value: string): void;
  onEnter(): void;
  onEscape?(): void;
  /** The arrow up from the first line. */
  onArrowUp?(): void;
  onWriting?(writing: boolean): void;
  /** Another field of the card takes a value: this one says whom it writes to. */
  besideValue?: boolean;
  disabled?: boolean;
}) {
  const composing = useRef(false);
  const label = besideValue ? t('Message to the agent') : t('Type your own answer');
  const keys = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (composing.current || isImeKey(event.nativeEvent) || event.shiftKey) return;
    const { selectionStart, value: written } = event.currentTarget;
    let act: (() => void) | undefined;
    if (event.key === 'Enter') act = onEnter;
    else if (event.key === 'Escape') act = onEscape;
    else if (event.key === 'ArrowUp' && !written.slice(0, selectionStart).includes('\n')) act = onArrowUp;
    if (!act) return;
    event.preventDefault();
    event.stopPropagation();
    if (!event.repeat) act();
  };
  return (
    <TextArea
      ref={ref}
      grows
      label={label}
      placeholder={label}
      value={value}
      maxLength={4000}
      disabled={disabled}
      spellCheck={false}
      onChange={onChange}
      onKeyDown={keys}
      onCompositionStart={() => {
        composing.current = true;
      }}
      onCompositionEnd={() => {
        composing.current = false;
      }}
      onFocus={() => onWriting?.(true)}
      onBlur={() => {
        composing.current = false;
        onWriting?.(false);
      }}
    />
  );
}

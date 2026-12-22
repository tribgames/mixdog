import { useMemo, useRef, type CompositionEvent, type FormEvent, type KeyboardEvent, type RefObject } from 'react';
import type { PageTypingField } from './use-browser-page-input';

type CompositionHandlers = {
  onKeyDown(event: KeyboardEvent<PageTypingField>): void;
  onInput(event: FormEvent<PageTypingField>): void;
  onCompositionStart(event: CompositionEvent<PageTypingField>): void;
  onCompositionUpdate(event: CompositionEvent<PageTypingField>): void;
  onCompositionEnd(event: CompositionEvent<PageTypingField>): void;
  clear(line: PageTypingField): void;
  moveLine(to: PageTypingField, text: string): void;
};

/** `finish()` commits a running composition to the page and ends the IME's. */
export function createCompositionFinisher(field: () => PageTypingField | null) {
  let composing = false;
  let text = '';
  /** What was committed for the IME; its own commit of it is an echo. */
  let echo: string | null = null;
  return {
    wrap<T extends CompositionHandlers>(input: T): T {
      return {
        ...input,
        onKeyDown: (event: KeyboardEvent<PageTypingField>) => {
          if (event.nativeEvent.keyCode !== 229) echo = null;
          input.onKeyDown(event);
        },
        onInput: (event: FormEvent<PageTypingField>) => {
          if (echo !== null && !composing) {
            const value = event.currentTarget.value;
            const committed = echo;
            echo = null;
            if (value === '' || value === committed) {
              event.currentTarget.value = '';
              return;
            }
          }
          input.onInput(event);
        },
        onCompositionStart: (event: CompositionEvent<PageTypingField>) => {
          composing = true;
          text = '';
          echo = null;
          input.onCompositionStart(event);
        },
        onCompositionUpdate: (event: CompositionEvent<PageTypingField>) => {
          // The IME still updating a composition already committed.
          if (!composing) return;
          text = event.data;
          input.onCompositionUpdate(event);
        },
        onCompositionEnd: (event: CompositionEvent<PageTypingField>) => {
          if (!composing) {
            event.currentTarget.value = '';
            return;
          }
          composing = false;
          input.onCompositionEnd(event);
        },
        clear: (line: PageTypingField) => {
          composing = false;
          input.clear(line);
        },
        moveLine: (to: PageTypingField, held: string) => {
          composing = false;
          echo = null;
          input.moveLine(to, held);
        },
      };
    },
    finish(input: Pick<CompositionHandlers, 'onCompositionEnd'>): void {
      if (!composing) return;
      const element = field();
      composing = false;
      echo = text;
      if (!element) return;
      // Through the page input's own end, so it reaches the document (and
      // field) the composition started in.
      input.onCompositionEnd({
        data: text,
        currentTarget: element,
      } as unknown as CompositionEvent<PageTypingField>);
      if (document.activeElement === element) {
        // Focus leaving the textarea ends the IME's composition (its commit is
        // the echo above); focusing it again keeps the keyboard where it was.
        element.blur();
        element.focus({ preventScroll: true });
      }
    },
  };
}

export function useCompositionFinisher<T extends CompositionHandlers>(
  input: T,
  field: RefObject<PageTypingField | null>
): { handlers: T; finish(): void } {
  const finisher = useMemo(() => createCompositionFinisher(() => field.current), [field]);
  const inputRef = useRef(input);
  inputRef.current = input;
  return useMemo(
    () => ({ handlers: finisher.wrap(input), finish: () => finisher.finish(inputRef.current) }),
    [finisher, input]
  );
}

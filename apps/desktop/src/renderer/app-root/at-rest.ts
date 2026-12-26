// Whether the person can be shown now what he did not ask for: nothing waits for his answer, and he is not typing.
import { useEffect, useSyncExternalStore } from 'react';

import { isTypingTarget } from '../question-card-keys';
import { onPersonAsked, whatAsksPerson } from '../waits-for-person';

/** Their fields hold no words of their own. */
const EDITORS = '.xterm, .monaco-editor';
/** Pages that tell nothing of what is typed in them. */
const PAGES = 'iframe, webview';

/** Where words were typed since it has the focus. A draft that only stands there is not being typed. */
let typedIn: Element | null = null;

function noteTyping({ type, target }: Event): void {
  if (type === 'focusout') typedIn = null;
  else if (target instanceof Element && (type === 'input' ? isTypingTarget(target) : target.closest(EDITORS)))
    typedIn = target;
}

function typing(): boolean {
  const field = document.activeElement;
  if (field?.matches(PAGES)) return true;
  if (!field || field !== typedIn) return false;
  if (field.closest(EDITORS)) return true;
  return ((field as HTMLInputElement).value ?? field.textContent ?? '').trim() !== '';
}

const atRest = (): boolean => !typing() && whatAsksPerson().length === 0;

function subscribe(listener: () => void): () => void {
  // The app empties a field after the key or the press that sent its words.
  const check = () => setTimeout(listener);
  const signs = ['input', 'keyup', 'click', 'focusin', 'focusout'];
  for (const sign of signs) document.addEventListener(sign, check, true);
  const stop = onPersonAsked(check);
  return () => {
    for (const sign of signs) document.removeEventListener(sign, check, true);
    stop();
  };
}
const NOTHING = () => () => {};

/** `wanted`: something is to be shown as soon as he is at rest; otherwise nothing is watched but where he types. */
export function useAtRest(wanted: boolean): boolean {
  useEffect(() => {
    const signs = ['input', 'keydown', 'focusout'];
    for (const sign of signs) document.addEventListener(sign, noteTyping, true);
    return () => {
      for (const sign of signs) document.removeEventListener(sign, noteTyping, true);
    };
  }, []);
  return useSyncExternalStore(
    wanted ? subscribe : NOTHING,
    () => wanted && atRest(),
    () => false
  );
}

/** An approval or a question waits, also under a popup. */
export const cardAsksPerson = (): boolean =>
  whatAsksPerson().some((element) => element.getAttribute('aria-modal') !== 'true');

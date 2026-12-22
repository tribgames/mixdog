import { type RefObject, useEffect, useLayoutEffect, useRef, useState } from 'react';

import type { DesktopRemoteBrowserFocusedField } from '../shared/contract-browser';
import { sendBarText } from './remote-send-bar';
import type { PageTypingField } from './use-browser-page-input';

/** The field the line is typing for. `secret` with no `id`: the PC cannot tell, or (`pending`) has not yet. */
interface Typed {
  documentId: string;
  id: string | undefined;
  secret: boolean;
  pending: boolean;
}

/** What of `text` may stay in the line now that it types for `now`: a secret
 *  only for its own field, and what was typed while nobody could tell only for
 *  a secret one; what was typed before the page told, for whichever it is.
 *  Another document keeps the `draft` alone: the part known to be plain. */
function keptText(was: Typed, now: Typed, text: string, draft: string): string {
  if (!was.secret) return text;
  const sameDocument = was.documentId === now.documentId;
  if (was.id) return sameDocument && was.id === now.id ? text : '';
  if (sameDocument && (now.secret || was.pending)) return text;
  return text.startsWith(draft) ? draft : '';
}

/** The remote view's one line for typing: a textarea, and a password input in
 *  its place while the page's focused field (`field`, absent when the PC does
 *  not tell) takes a secret or is not known — the only field no phone keyboard
 *  learns from or corrects. `keyboardRef` is the one in use, `secretFieldRef`
 *  the field its secret is for (null: the page has not told). A secret is also
 *  forgotten once the view closes (`active`) or the app goes to the background;
 *  `lost` hears of any text that is. */
export function useTypingLine({
  keyboardRef,
  secretFieldRef,
  documentId,
  field,
  active,
  input,
  lost,
}: {
  keyboardRef: RefObject<PageTypingField | null>;
  secretFieldRef: RefObject<string | null | undefined>;
  documentId: string;
  field: DesktopRemoteBrowserFocusedField | undefined;
  active: boolean;
  input: { clear(line: PageTypingField): void; moveLine(to: PageTypingField, text: string): void };
  lost(): void;
}) {
  const id = field?.id;
  const secret = field?.secret === true;
  const pending = field?.pending === true;
  const plainRef = useRef<HTMLTextAreaElement | null>(null);
  const secretRef = useRef<HTMLInputElement | null>(null);
  const typed = useRef<Typed>({ documentId, id, secret: false, pending: false });
  const draft = useRef('');
  const [masked, setMasked] = useState(secret);
  const inputRef = useRef(input);
  inputRef.current = input;
  const lostRef = useRef(lost);
  lostRef.current = lost;

  useLayoutEffect(() => {
    const was = typed.current;
    const now = { documentId, id, secret, pending };
    typed.current = now;
    const from = was.secret ? secretRef.current : plainRef.current;
    const to = secret ? secretRef.current : plainRef.current;
    keyboardRef.current = to;
    if (pending) secretFieldRef.current = null;
    else secretFieldRef.current = secret ? id : undefined;
    if (from && to) {
      const text = sendBarText(from.value);
      const kept = keptText(was, now, text, draft.current);
      if (!was.secret) draft.current = text;
      else if (!kept.startsWith(draft.current)) draft.current = '';
      if (from !== to) {
        inputRef.current.moveLine(to, kept);
        if (document.activeElement === from) to.focus({ preventScroll: true });
        from.value = '';
      } else if (kept !== text) {
        inputRef.current.clear(from);
        if (kept) inputRef.current.moveLine(from, kept);
      }
      if (kept !== text) lostRef.current();
    }
    // The line left goes only now, before anything is painted: hidden or removed with the focus in it, it would take
    // the focus along, and the phone's keyboard with it.
    setMasked(secret);
  }, [documentId, id, secret, pending, keyboardRef, secretFieldRef]);
  useLayoutEffect(
    () => () => {
      keyboardRef.current = null;
      secretFieldRef.current = undefined;
    },
    [keyboardRef, secretFieldRef]
  );

  useEffect(() => {
    if (!secret) return undefined;
    const forget = () => {
      const line = secretRef.current;
      const text = line && sendBarText(line.value);
      if (!text) return;
      inputRef.current.clear(line);
      const plain = typed.current.id || !text.startsWith(draft.current) ? '' : draft.current;
      if (plain) inputRef.current.moveLine(line, plain);
      if (plain !== text) lostRef.current();
    };
    if (!active) {
      forget();
      return undefined;
    }
    const hidden = () => {
      if (document.visibilityState === 'hidden') forget();
    };
    document.addEventListener('visibilitychange', hidden);
    window.addEventListener('pagehide', forget);
    return () => {
      document.removeEventListener('visibilitychange', hidden);
      window.removeEventListener('pagehide', forget);
    };
  }, [secret, active]);

  return { plainShown: !(secret && masked), secretShown: secret || masked, plainRef, secretRef };
}

import type { WebContents } from 'electron';

import { BROWSER_INPUT_FOCUS_MOVED } from '../../shared/browser-input-policy';
import type { DesktopRemoteBrowserFocusedField, DesktopRemoteBrowserPageInput } from '../../shared/contract-browser';
import { browserDocumentId, type BrowserGuestStateStore } from './host-state';
import type { BrowserRemoteControlHost } from './remote-stream';

type PageInputType = 'pointer' | 'wheel' | 'text' | 'key' | 'composition' | 'composition-end' | 'choose-option';

/** A control that is a person's input to the page, sent document-bound. */
export function isPageInputControl<T extends { type: string }>(
  control: T
): control is Extract<T, { type: PageInputType }> {
  return (
    control.type === 'pointer' ||
    control.type === 'wheel' ||
    control.type === 'text' ||
    control.type === 'key' ||
    control.type === 'composition' ||
    control.type === 'composition-end' ||
    control.type === 'choose-option'
  );
}

/** Throws unless `guest` is still the session's page showing `documentId`. */
export function pageInputGuard(
  state: BrowserGuestStateStore,
  host: Pick<BrowserRemoteControlHost, 'currentGuest'>,
  sessionId: string,
  guest: WebContents,
  documentId: string
): () => void {
  return () => {
    if (
      guest.isDestroyed() ||
      state.for(guest).crashed ||
      host.currentGuest(sessionId) !== guest ||
      documentId !== browserDocumentId(state, guest)
    ) {
      throw new Error('Remote Browser Use page changed; input was not sent.');
    }
  };
}

/** Sends typed input on; what was typed for a secret field (`secretField`)
 *  only while that field has the focus, and not the Enter behind it either. */
export function createSecretInput(
  /** null: it cannot be told. */
  focusOf: (guest: WebContents, signal?: AbortSignal) => Promise<DesktopRemoteBrowserFocusedField | null>
) {
  /** By page: the field whose text was refused last. */
  const refused = new WeakMap<WebContents, string>();
  /** By page: the fields whose text moved the focus on to `at` (the boxes of a
   *  one-time code). A viewer still names the one it last saw. */
  const passed = new WeakMap<WebContents, { fields: ReadonlySet<string>; at: string }>();
  return async function dispatchSecret(
    guest: WebContents,
    { type, secretField: field }: DesktopRemoteBrowserPageInput,
    dispatch: () => Promise<void>,
    signal?: AbortSignal
  ): Promise<void> {
    if (field === undefined || (type === 'key' && refused.get(guest) !== field)) return dispatch();
    const focused = await focusOf(guest, signal);
    const on = passed.get(guest);
    const there = field
      ? focused !== null && (focused.id === field || (focused.id === on?.at && on.fields.has(field)))
      : focused === null || focused.secret;
    if (!there) {
      refused.set(guest, field);
      throw new Error(BROWSER_INPUT_FOCUS_MOVED);
    }
    refused.delete(guest);
    await dispatch();
    if (!focused?.id) return;
    void focusOf(guest, signal).then(
      (next) => {
        if (!next?.id || next.id === focused.id) return;
        const fields = new Set(on?.at === focused.id ? on.fields : []).add(focused.id);
        passed.set(guest, { fields, at: next.id });
      },
      () => undefined
    );
  };
}

import type { DesktopBrowserPageAction, DesktopRemoteBrowserControl } from '../shared/contract';
import { browserTypingInput } from '../shared/browser-input-policy';

export interface RemoteInputFrame {
  documentId: string;
  width: number;
  height: number;
  viewportWidth: number;
  viewportHeight: number;
}

/** The client surface `useBrowserPageInput` drives, backed by the relay
 * stream. Hover/drag motion and wheel ticks coalesce to one per animation
 * frame; anything else flushes them first, so press/release never reorder.
 * What is typed before the page's focused field is known waits for it here,
 * and whatever is done on the page after it waits behind it. */
export function createRemoteBrowserInputClient(options: {
  frame(): RemoteInputFrame | null;
  send(control: DesktopRemoteBrowserControl): Promise<void>;
  failure(message: string): void;
  /** The page field a secret is typed for now, '' while the PC cannot tell; undefined: not a secret; null: the page
   *  has not told yet. */
  secretField?(): string | null | undefined;
  /** `action` reaches no page. */
  lost?(action: DesktopBrowserPageAction): void;
  shortcut(name: string): void;
  requestFrame?(callback: () => void): number;
  cancelFrame?(handle: number): void;
}) {
  const request = options.requestFrame ?? ((callback) => window.requestAnimationFrame(callback));
  const cancel = options.cancelFrame ?? ((handle) => window.cancelAnimationFrame(handle));
  type Pointer = Extract<DesktopBrowserPageAction, { type: 'pointer' }>;
  type Wheel = Extract<DesktopBrowserPageAction, { type: 'wheel' }>;
  let pending: { kind: 'move'; action: Pointer } | { kind: 'wheel'; action: Wheel } | null = null;
  let handle = 0;

  type Held = { action: DesktopBrowserPageAction; documentId: string };
  let held: Held[] = [];

  const deliver = ({ action, documentId }: Held): void => {
    const typed = browserTypingInput(action) && (action.type !== 'key' || action.key === 'Enter');
    const secretField = typed ? options.secretField?.() : undefined;
    void options.send({
      ...action,
      documentId,
      ...(secretField == null ? {} : { secretField }),
    } as DesktopRemoteBrowserControl);
  };
  const dispatch = (action: DesktopBrowserPageAction): void => {
    const frame = options.frame();
    if (!frame) {
      options.failure('Browser page is not ready.');
      options.lost?.(action);
      return;
    }
    if (['back', 'forward', 'reload', 'stop'].includes(action.type)) {
      void options.send(action as DesktopRemoteBrowserControl);
      return;
    }
    const next = { action, documentId: frame.documentId };
    if (!held.length && !(browserTypingInput(action) && options.secretField?.() === null)) deliver(next);
    else if (action.type !== 'pointer' || action.phase !== 'mouseMoved' || action.buttons) held.push(next);
  };
  const flush = (): void => {
    if (handle) cancel(handle);
    handle = 0;
    const next = pending;
    pending = null;
    if (next) dispatch(next.action);
  };
  const inputToken = (): string => options.frame()?.documentId ?? '';

  return {
    frame: options.frame,
    inputToken,
    shortcut: options.shortcut,
    fire(action: DesktopBrowserPageAction, token?: string): void {
      if (token !== undefined && token !== inputToken()) {
        options.failure('Browser page changed; input was not sent.');
        options.lost?.(action);
        return;
      }
      if (action.type === 'pointer' && action.phase === 'mouseMoved') {
        const held = pending?.kind === 'move' ? pending.action : null;
        if (
          held &&
          held.buttons === action.buttons &&
          held.button === action.button &&
          held.modifiers === action.modifiers
        ) {
          Object.assign(held, action);
          return;
        }
        flush();
        pending = { kind: 'move', action: { ...action } };
        handle = request(flush);
        return;
      }
      if (action.type === 'wheel') {
        const held = pending?.kind === 'wheel' ? pending.action : null;
        if (held && held.x === action.x && held.y === action.y) {
          held.deltaX += action.deltaX;
          held.deltaY += action.deltaY;
          return;
        }
        flush();
        pending = { kind: 'wheel', action: { ...action } };
        handle = request(flush);
        return;
      }
      flush();
      dispatch(action);
    },
    /** Discard coalesced motion/wheel that has not been dispatched. */
    reset(): void {
      if (handle) cancel(handle);
      handle = 0;
      pending = null;
    },
    /** The shown document is `documentId` ('': none), and its field may be known now: what waited goes to it, or is
     *  lost with the document it was meant for. */
    settle(documentId: string): void {
      const waited = held;
      held = waited.filter((next) => next.documentId === documentId);
      for (const next of waited) if (next.documentId !== documentId) options.lost?.(next.action);
      if (options.secretField?.() === null) return;
      const due = held;
      held = [];
      due.forEach(deliver);
    },
    /** Send anything still waiting for its frame (before unmount). */
    flush,
  };
}

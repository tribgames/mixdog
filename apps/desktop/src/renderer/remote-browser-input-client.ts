import type { DesktopBrowserPageAction, DesktopRemoteBrowserControl } from '../shared/contract';
import { browserTypingInput } from '../shared/browser-input-policy';

export interface RemoteInputFrame {
  documentId: string;
  width: number;
  height: number;
  viewportWidth: number;
  viewportHeight: number;
}

/** Moves and scrolls sent and not yet answered; what is made past it waits and is merged. On a PC that orders input they follow each other
 *  without waiting for an answer: at 400 ms that is one every 50 ms, and on a fast link never less than one a frame. */
const MOTION_IN_FLIGHT = 8;
/** Scrolls at different places waiting, per motion in flight: past it the oldest is dropped, so a click behind them is never far away. */
const SCROLLS_WAITING = 4;
/** The largest scroll the PC takes (`wheel` of its input check). */
const MAX_WHEEL_DELTA = 20_000;

/** The client surface `useBrowserPageInput` drives, backed by the relay
 * stream. Hover/drag motion and wheel ticks coalesce to one per animation
 * frame, and to fewer while the PC has not answered the last ones; anything
 * else sends them first, so press/release never reorder.
 * What is typed before the page's focused field is known waits for it here,
 * and whatever is done on the page after it waits behind it. */
export function createRemoteBrowserInputClient(options: {
  frame(): RemoteInputFrame | null;
  /** Settles once the PC answered (or the control was dropped). */
  send(control: DesktopRemoteBrowserControl): Promise<void>;
  /** The PC applies input in the order it arrives (read per send, as the input queue does). */
  pipelined?(): boolean;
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
  type Motion = { kind: 'move'; action: Pointer } | { kind: 'wheel'; action: Wheel };
  /** Moves and scrolls not sent yet, oldest first. */
  let waiting: Motion[] = [];
  let unanswered = 0;
  let handle = 0;
  const inFlight = (): number => (options.pipelined?.() === true ? MOTION_IN_FLIGHT : 1);

  type Held = { action: DesktopBrowserPageAction; documentId: string };
  let held: Held[] = [];

  const deliver = ({ action, documentId }: Held): Promise<void> => {
    const typed = browserTypingInput(action) && (action.type !== 'key' || action.key === 'Enter');
    const secretField = typed ? options.secretField?.() : undefined;
    return options.send({
      ...action,
      documentId,
      ...(secretField == null ? {} : { secretField }),
    } as DesktopRemoteBrowserControl);
  };
  /** The control's answer, or undefined when nothing was sent. */
  const dispatch = (action: DesktopBrowserPageAction): Promise<void> | undefined => {
    const frame = options.frame();
    if (!frame) {
      options.failure('Browser page is not ready.');
      options.lost?.(action);
      return;
    }
    if (['back', 'forward', 'reload', 'stop'].includes(action.type)) {
      return options.send(action as DesktopRemoteBrowserControl);
    }
    const next = { action, documentId: frame.documentId };
    if (!held.length && !(browserTypingInput(action) && options.secretField?.() === null)) return deliver(next);
    if (action.type !== 'pointer' || action.phase !== 'mouseMoved' || action.buttons) held.push(next);
  };
  const sendOldest = (): void => {
    const next = waiting.shift();
    const sent = next && dispatch(next.action);
    if (!sent) return;
    unanswered += 1;
    const answered = (): void => {
      unanswered -= 1;
      if (!handle) drain();
    };
    sent.then(answered, answered);
  };
  const drain = (): void => {
    while (waiting.length && unanswered < inFlight()) sendOldest();
  };
  const cancelWaitingFrame = (): void => {
    if (handle) cancel(handle);
    handle = 0;
  };
  const flush = (): void => {
    cancelWaitingFrame();
    while (waiting.length) sendOldest();
  };
  const mergeWheel = (action: Wheel): boolean => {
    // Moves made since it do not matter: a scroll carries its own place.
    const last = waiting.findLast((motion) => motion.kind === 'wheel')?.action as Wheel | undefined;
    if (!last || last.x !== action.x || last.y !== action.y) return false;
    const deltaX = last.deltaX + action.deltaX;
    const deltaY = last.deltaY + action.deltaY;
    if (Math.max(Math.abs(deltaX), Math.abs(deltaY)) > MAX_WHEEL_DELTA) return false;
    Object.assign(last, { deltaX, deltaY });
    return true;
  };
  const mergeMove = (action: Pointer): boolean => {
    const at = waiting.findLastIndex((motion) => motion.kind === 'move');
    const earlier = waiting[at]?.action as Pointer | undefined;
    if (
      !earlier ||
      earlier.buttons !== action.buttons ||
      earlier.button !== action.button ||
      earlier.modifiers !== action.modifiers
    )
      return false;
    if (at === waiting.length - 1) {
      Object.assign(earlier, action);
      return true;
    }
    // A place only passed on the way no longer matters; the scrolls made since keep theirs.
    waiting.splice(at, 1);
    return false;
  };
  const wait = (motion: Motion): void => {
    if (motion.kind === 'wheel' ? mergeWheel(motion.action) : mergeMove(motion.action)) return;
    waiting.push(motion);
    const scrolls = waiting.filter(({ kind }) => kind === 'wheel');
    if (scrolls.length > SCROLLS_WAITING * inFlight()) waiting.splice(waiting.indexOf(scrolls[0]), 1);
    // With the last ones unanswered, their answer sends it.
    if (handle || unanswered >= inFlight()) return;
    handle = request(() => {
      handle = 0;
      drain();
    });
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
      if (action.type === 'pointer' && action.phase === 'mouseMoved') wait({ kind: 'move', action: { ...action } });
      else if (action.type === 'wheel') wait({ kind: 'wheel', action: { ...action } });
      else {
        flush();
        void dispatch(action);
      }
    },
    /** Discard coalesced motion/wheel that has not been dispatched. */
    reset(): void {
      cancelWaitingFrame();
      waiting = [];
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
      for (const next of due) void deliver(next);
    },
    /** Send anything still waiting for its turn (before unmount). */
    flush,
  };
}

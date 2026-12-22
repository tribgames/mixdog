// What Node does to a call from the moment it is on the wire (remote-shim-calls.ts:239-268), shared by the router's calls and the view sync's
// request: a bounded send phase, then -- once the frame has left -- a restarted deadline and a probe of the leg when nothing at all has arrived
// for a while after the send (a socket that died silently still reads as open, so its calls would otherwise wait out their full deadline).
import { armRemoteCallDeadline } from './remote-call-deadline';

/** A call on the wire this long with nothing arriving from the relay probes the leg. How long a leg may stay silent before the probe gives
 *  it up is its session's to say (relay-session.ts `allowance`), of which this is the least. */
export const SILENT_CALL_PROBE_MS = 5_000;

type Timers = Pick<Window, 'setTimeout' | 'clearTimeout'>;

/** What a send's answer has to arrive over (phone-boot.ts `sendLink`). */
export interface SendLink {
  /** The page is in front: visible, not frozen, and not suspended by the native app. */
  present(): boolean;
  /** An answer can reach the page now: it is present, and the link to the PC the send went to is ready. */
  live(): boolean;
  /** The link can no longer become live: the pairing the send went out under was replaced, its client closed, or the PC refused
   *  this app's version. */
  ended(): boolean;
  /** Called on each change of any of these. Returns the unsubscribe. */
  onChange(listener: () => void): () => void;
  /** Holds background suspension while a send is pending, until `over` aborts or `BACKGROUND_GRACE_MS` elapses. */
  pending?(over: AbortSignal): void;
}

/** One attempt of a send (recoverable-creation.ts), as the router takes it. */
export interface SendAttempt {
  /** Its deadline counts only while this link is live; without one (a room's message) it runs on the page's clock. */
  readonly link?: SendLink;
  /** Its send ended (its budget ran out, or its link ended): not sent yet, it is not sent. */
  withdrawn(): boolean;
  /** Aborts once its send is over, however it ended. */
  readonly over: AbortSignal;
  /** A mutation of the send is being written: from now on the core may have it. */
  written(): void;
}

/** Timers that count only the time `running()` held. */
export interface LiveClock extends Timers {
  /** The ms counted since the clock began. */
  now(): number;
  /** Clears every timer and stops following `onChange`. */
  stop(): void;
}

/** A timer of this clock runs once its delay has passed while `running()`, which `onChange` reports changes of: a pause keeps what
 *  is left of it. */
export function liveClock(
  running: () => boolean,
  onChange: SendLink['onChange'],
  timers: Timers = window,
  clock: () => number = Date.now
): LiveClock {
  type Timer = { due: number; run: () => void; handle?: number };
  const waiting = new Map<number, Timer>();
  let ids = 0;
  let live = running();
  let counted = 0;
  let since = clock();
  const now = (): number => {
    const at = clock();
    if (live) counted += at - since;
    since = at;
    return counted;
  };
  const arm = (id: number, timer: Timer): void => {
    timer.handle = timers.setTimeout(() => fire(id, timer), Math.max(0, timer.due - now()));
  };
  const fire = (id: number, timer: Timer): void => {
    timer.handle = undefined;
    if (now() < timer.due) {
      arm(id, timer);
      return;
    }
    waiting.delete(id);
    timer.run();
  };
  const unfollow = onChange(() => {
    now();
    if (running() === live) return;
    live = !live;
    for (const [id, timer] of waiting) {
      if (timer.handle !== undefined) timers.clearTimeout(timer.handle);
      timer.handle = undefined;
      if (live) arm(id, timer);
    }
  });
  const clear = (id: number | undefined): void => {
    if (id === undefined) return;
    const timer = waiting.get(id);
    if (!timer) return;
    waiting.delete(id);
    if (timer.handle !== undefined) timers.clearTimeout(timer.handle);
  };
  return {
    now,
    setTimeout: (handler: TimerHandler, delay = 0): number => {
      const id = ++ids;
      const timer: Timer = { due: now() + delay, run: () => (handler as () => void)() };
      waiting.set(id, timer);
      if (live) arm(id, timer);
      return id;
    },
    clearTimeout: clear,
    stop: () => {
      unfollow();
      for (const id of [...waiting.keys()]) clear(id);
    },
  };
}

export interface CallWatch {
  /** The frame has left this page: the deadline restarts and the silence is measured from now. */
  transmitted(): void;
  /** A transfer chunk was acknowledged: allow another window to move the rest. */
  progressed(): void;
  /** The call settled. */
  cancel(): void;
}

/** Arms the send-phase deadline for call `id` (which `pending` holds until it settles). */
export function armCallWatch(
  pending: Pick<Map<number, unknown>, 'has' | 'delete'>,
  id: number,
  reject: (error: Error) => void,
  probe: () => void,
  silentSince: (since: number) => boolean,
  timers: Timers = window,
  now: () => number = Date.now
): CallWatch {
  let cancelDeadline = armRemoteCallDeadline(pending, id, reject, probe, timers, now);
  let silence: number | undefined;
  return {
    transmitted() {
      if (!pending.has(id)) return;
      cancelDeadline();
      cancelDeadline = armRemoteCallDeadline(pending, id, reject, probe, timers, now);
      const sentAt = Date.now();
      silence = timers.setTimeout(() => {
        // One probe at a time; any frame since the send proves the leg.
        if (pending.has(id) && silentSince(sentAt)) probe();
      }, SILENT_CALL_PROBE_MS);
    },
    progressed() {
      if (!pending.has(id)) return;
      cancelDeadline();
      cancelDeadline = armRemoteCallDeadline(pending, id, reject, probe, timers, now);
    },
    cancel() {
      cancelDeadline();
      if (silence !== undefined) timers.clearTimeout(silence);
    },
  };
}

// How long each stage of one connection wait took on this phone, kept for Settings → Connection: a cold start (from
// navigation), a first pairing (from the approved credential), a return from the background, a redial. It is fed only by
// events the connection already raises (apps/mobile/src/phone-boot.ts). Each socket's events (a leg) belong to the wait
// that dialed or adopted that socket and to no other, and a wait ends usable (the core confirmed the view on its socket and
// a frame followed) or with a reason. Entries are fixed tokens only: never error text, URLs, credentials or transcript data.
import { nativeAppInfo } from '../shared/native-app';
import { remoteWindowInfo } from '../shared/remote-window';
import { isTouchDevice, readSurfaceProbe } from '../shared/surface-class';
import { isRemoteBrowserRenderer } from './remote-ui-projection';

export type ConnectionTimelinePath = 'cold' | 'pairing' | 'return' | 'redial';

export type ConnectionTimelinePhase =
  | 'page-load'
  | 'dial'
  | 'reuse'
  | 'open'
  | 'challenge'
  | 'e2ee-ready'
  | 'initialize'
  | 'probe'
  | 'synced'
  | 'usable';

export interface ConnectionTimelineEntry {
  readonly phase: ConnectionTimelinePhase;
  /** Monotonic ms since the wait began (since navigation for a cold start). */
  readonly atMs: number;
  /** Ms since the entry before it. */
  readonly deltaMs: number;
}

export interface ConnectionTimelineRecord {
  readonly id: number;
  readonly path: ConnectionTimelinePath;
  /** What started a redial. */
  readonly reason?: string;
  /** Why the wait ended before the screen was usable; absent when it was. */
  readonly endedReason?: string;
  /** The wall clock read together with the monotonic one at the wait's start boundary: a cold start's is its `page-load`
   *  entry (when the bundle began; the page's monotonic clock is 0 at navigation), every other wait's is its atMs 0. */
  readonly startedWallMs: number;
  readonly totalMs: number;
  /** Sockets this wait dialed again after one it had dialed ended. */
  readonly retries: number;
  readonly retryReason?: string;
  readonly phases: readonly ConnectionTimelineEntry[];
}

export interface ConnectionTimelineClock {
  /** Monotonic ms; the page's is `performance.now()`, 0 at navigation. */
  now(): number;
  wallNow(): number;
  frame(callback: () => void): void;
}

/** Both clocks, read at one instant. */
export interface ConnectionTimelineMark {
  readonly mono: number;
  readonly wall: number;
}

/** Every method returns normally, whatever fails inside it. */
export interface ConnectionTimeline {
  /** A wait starts now (a cold start at the page's captured start). A return replaces a running wait; any other start joins it. */
  begin(path: ConnectionTimelinePath, reason?: string): void;
  /** A socket open starts: the takeover of a parked socket, unless `created` follows in the same turn. */
  dialing(): void;
  /** The open that is starting makes a new socket (the connector's `createSocket`, called only when it parked none). */
  created(): void;
  /** The socket opened, or a challenge arrived on it. */
  encrypting(): void;
  ready(): void;
  initialized(): void;
  /** The relay answered a wake probe, which never proves the screen usable; `checking` while a feed check is to follow it or
   *  under way. A wait kept on a socket the core already confirmed, with no check either way, ends here: no confirmation is due. */
  probeAnswered(checking: boolean): void;
  /** The core confirmed the view on the current socket (a sync, or a feed check). */
  synced(): void;
  /** The current socket ended, or its open could make none; `redial` when the page dials again in front of the user. */
  closed(label: string, redial: boolean): void;
  /** The page suspended the current socket: what it still reports belongs to the background. */
  released(): void;
  /** The page left the foreground. */
  away(reason: string): void;
  /** The pairing or the client ended: the current socket is forgotten too. */
  end(reason: string): void;
  /** The boot cover is gone: a confirmed wait is usable on the next frame. `paintAwaited`: the first conversation is still to
   *  paint. */
  coverHidden(paintAwaited?: boolean): void;
  conversationPainted(): void;
  /** When this page's first conversation painted (wall clock); `awaited` while it is still to come. */
  firstPaint(): { readonly awaited: boolean; readonly wallMs?: number };
  /** Newest first; the same array until the next record. */
  records(): readonly ConnectionTimelineRecord[];
  /** Told after a record was added or the first conversation painted, never inside the call that did it. */
  subscribe(listener: () => void): () => void;
}

const HISTORY_LIMIT = 5;

interface Leg {
  readonly owner: Wait | null;
  fresh: boolean;
  encrypts: number;
  initialized: boolean;
  /** The core confirmed the view on this socket, whichever wait (if any) was following it then. */
  confirmed: boolean;
  closed: boolean;
  released: boolean;
}

interface Entry {
  /** `socket`: the leg's open, named `dial` or `reuse` by what the connector selected for it. */
  readonly phase: ConnectionTimelinePhase | 'socket';
  readonly atMs: number;
  readonly leg: Leg | null;
}

interface Wait {
  readonly id: number;
  readonly path: ConnectionTimelinePath;
  readonly reason: string | undefined;
  readonly origin: number;
  readonly startedWallMs: number;
  readonly entries: Entry[];
  leg: Leg | null;
  synced: Leg | null;
  framed: Leg | null;
  retries: number;
  retryReason: string | undefined;
  retryPending: string | undefined;
}

function finite(value: number): number {
  if (!Number.isFinite(value)) throw new RangeError('clock');
  return value;
}

/** A phone or tablet: the phone app, or a touch device's browser. Never a PC, a second PC's remote-host window included
 *  (its user agent drops the Electron token, main/remote-hosts.ts). */
function isPhoneTimingSurface(): boolean {
  if (!isRemoteBrowserRenderer() || remoteWindowInfo()) return false;
  return nativeAppInfo() !== null || isTouchDevice(readSurfaceProbe(navigator, window));
}

/** A recorder of its own on `clock`, with the cold start mark its page captured, if any. */
export function createConnectionTimeline(
  clock: ConnectionTimelineClock,
  coldMark: ConnectionTimelineMark | null = null
): ConnectionTimeline {
  let coldStart = coldMark;
  let wait: Wait | null = null;
  let leg: Leg | null = null;
  let coverHidden = false;
  let paint: { readonly awaited: boolean; readonly wallMs?: number } = { awaited: false };
  let nextId = 1;
  let history: readonly ConnectionTimelineRecord[] = [];
  const listeners = new Set<() => void>();
  let telling = false;

  const tell = (): void => {
    if (telling) return;
    telling = true;
    setTimeout(() => {
      telling = false;
      for (const listener of [...listeners]) {
        try {
          listener();
        } catch {
          /* one subscriber's fault keeps no other from being told */
        }
      }
    }, 0);
  };
  const lastAt = (of: Wait): number => of.entries[of.entries.length - 1]?.atMs ?? 0;
  const elapsed = (of: Wait): number => Math.max(lastAt(of), Math.round(finite(clock.now()) - of.origin));
  const publish = (ended: Wait, totalMs: number, endedReason?: string): void => {
    if (wait === ended) wait = null;
    let previous = 0;
    const phases = ended.entries.map(({ phase, atMs, leg: of }): ConnectionTimelineEntry => {
      const deltaMs = atMs - previous;
      previous = atMs;
      return { phase: phase === 'socket' ? (of?.fresh ? 'dial' : 'reuse') : phase, atMs, deltaMs };
    });
    const record: ConnectionTimelineRecord = {
      id: ended.id,
      path: ended.path,
      ...(ended.reason ? { reason: ended.reason } : {}),
      ...(endedReason ? { endedReason } : {}),
      startedWallMs: ended.startedWallMs,
      totalMs,
      retries: ended.retries,
      ...(ended.retryReason ? { retryReason: ended.retryReason } : {}),
      phases,
    };
    history = [record, ...history].slice(0, HISTORY_LIMIT);
    tell();
  };
  const finish = (ended: Wait, reason: string): void => publish(ended, elapsed(ended), reason);
  // A failure ends the wait it was recording with what that wait already holds (no clock is read again), so a wait ends
  // with a reason whatever fails; it is not the connection's protection, which is its own (phone-boot.ts `note`).
  const guard =
    <A extends unknown[]>(run: (...args: A) => void) =>
    (...args: A): void => {
      try {
        run(...args);
      } catch {
        const failed = wait;
        wait = null;
        try {
          if (failed) publish(failed, lastAt(failed), 'recorder fault');
        } catch {
          /* the record is lost; the connection is not */
        }
      }
    };

  const mark = (into: Wait, phase: Entry['phase'], owner: Leg | null): void => {
    if (into.entries.some((entry) => entry.phase === phase && entry.leg === owner)) return;
    into.entries.push({ phase, atMs: elapsed(into), leg: owner });
  };
  /** The running wait, when it follows the current socket and that socket is still its own. */
  const following = (): Wait | null => (wait && leg && wait.leg === leg && !leg.closed && !leg.released ? wait : null);
  const markLeg = (phase: ConnectionTimelinePhase): void => {
    const into = following();
    if (into) mark(into, phase, leg);
  };
  const usableNext = (of: Wait): void => {
    const confirmed = of.synced;
    if (!coverHidden || !confirmed || of.framed === confirmed) return;
    of.framed = confirmed;
    clock.frame(
      guard(() => {
        if (wait !== of || of.leg !== confirmed || confirmed.closed) return;
        mark(of, 'usable', null);
        publish(of, lastAt(of));
      })
    );
  };
  const start = (path: ConnectionTimelinePath, reason?: string): void => {
    const boundary = path === 'cold' ? coldStart : null;
    coldStart = null;
    const origin = boundary ? 0 : finite(clock.now());
    const wall = boundary ? boundary.wall : finite(clock.wallNow());
    const started: Wait = {
      id: nextId++,
      path,
      reason,
      origin,
      startedWallMs: Math.round(wall),
      entries: boundary ? [{ phase: 'page-load', atMs: Math.max(0, Math.round(boundary.mono)), leg: null }] : [],
      leg: leg && !leg.closed && !leg.released ? leg : null,
      synced: null,
      framed: null,
      retries: 0,
      retryReason: undefined,
      retryPending: undefined,
    };
    wait = started;
  };

  return {
    begin: guard((path: ConnectionTimelinePath, reason?: string) => {
      if (wait) {
        if (path !== 'return') return;
        finish(wait, 'superseded');
      }
      start(path, reason);
    }),
    dialing: guard(() => {
      const opened: Leg = {
        owner: wait,
        fresh: false,
        encrypts: 0,
        initialized: false,
        confirmed: false,
        closed: false,
        released: false,
      };
      leg = opened;
      if (!wait) return;
      if (wait.retryPending !== undefined) {
        wait.retries += 1;
        wait.retryReason = wait.retryPending;
        wait.retryPending = undefined;
      }
      wait.leg = opened;
      mark(wait, 'socket', opened);
    }),
    created: guard(() => {
      if (leg && !leg.closed) leg.fresh = true;
    }),
    encrypting: guard(() => {
      if (!leg || leg.closed) return;
      leg.encrypts += 1;
      markLeg(!leg.fresh || leg.encrypts > 1 ? 'challenge' : 'open');
    }),
    ready: guard(() => markLeg('e2ee-ready')),
    initialized: guard(() => {
      if (!leg || leg.closed) return;
      leg.initialized = true;
      markLeg('initialize');
    }),
    probeAnswered: guard((checking: boolean) => {
      const into = following();
      if (!into || !leg) return;
      mark(into, 'probe', leg);
      if (!checking && leg.confirmed && into.synced !== leg) finish(into, 'no check due');
    }),
    synced: guard(() => {
      if (!leg?.initialized || leg.closed) return;
      leg.confirmed = true;
      const into = following();
      if (!into) return;
      mark(into, 'synced', leg);
      into.synced = leg;
      usableNext(into);
    }),
    closed: guard((label: string, redial: boolean) => {
      const ended = leg;
      if (!ended || ended.closed) return;
      ended.closed = true;
      if (ended.released) return;
      const into = wait;
      if (into?.leg === ended) {
        into.leg = null;
        into.synced = null;
        into.framed = null;
        for (let i = into.entries.length - 1; i >= 0; i -= 1) {
          if (into.entries[i]?.leg === ended) into.entries.splice(i, 1);
        }
        if (ended.owner === into) into.retryPending = label;
        return;
      }
      if (!into && redial) start('redial', label);
    }),
    released: guard(() => {
      if (leg && !leg.closed) leg.released = true;
    }),
    away: guard((reason: string) => {
      coldStart = null;
      if (wait) finish(wait, reason);
    }),
    end: guard((reason: string) => {
      coldStart = null;
      leg = null;
      if (wait) finish(wait, reason);
    }),
    coverHidden: guard((paintAwaited = false) => {
      coverHidden = true;
      if (paint.wallMs === undefined) paint = { awaited: paintAwaited };
      if (wait) usableNext(wait);
    }),
    conversationPainted: guard(() => {
      if (paint.wallMs !== undefined) return;
      paint = { awaited: false, wallMs: Math.round(finite(clock.wallNow())) };
      tell();
    }),
    firstPaint: () => paint,
    records: () => history,
    subscribe: (listener) => {
      listeners.add(listener);
      return () => void listeners.delete(listener);
    },
  };
}

let page: ConnectionTimeline | null = null;

/** This page's recorder; null on every surface that records nothing (`installConnectionTimeline` made none). */
export function connectionTimeline(): ConnectionTimeline | null {
  return page;
}

/** Run as early as the bundle runs (remote-bundle-start.ts): on a phone only, makes the page's recorder, with the cold start
 *  mark of a page in front of the user. Anything that fails leaves the page without one. */
export function installConnectionTimeline(): void {
  try {
    if (page || !isPhoneTimingSurface()) return;
    const clock: ConnectionTimelineClock = {
      now: () => performance.now(),
      wallNow: () => Date.now(),
      frame: (callback) => void requestAnimationFrame(callback),
    };
    const coldStart =
      document.visibilityState === 'hidden' ? null : { mono: finite(clock.now()), wall: finite(clock.wallNow()) };
    page = createConnectionTimeline(clock, coldStart);
  } catch {
    page = null;
  }
}

function clockTime(wallMs: number): string {
  const at = new Date(wallMs);
  return [at.getHours(), at.getMinutes(), at.getSeconds()].map((part) => String(part).padStart(2, '0')).join(':');
}

/** One copyable block: path, start wall time, outcome, then a line per phase with its delta and its time since the
 *  start, in columns that line up. */
export function formatConnectionTimeline(record: ConnectionTimelineRecord): string {
  const unit = record.retries === 1 ? 'retry' : 'retries';
  const retries =
    record.retries > 0 ? ` [${record.retries} ${unit}${record.retryReason ? `: ${record.retryReason}` : ''}]` : '';
  const heading = `${record.path}${record.reason ? ` (${record.reason})` : ''}${retries}`;
  const outcome = record.endedReason
    ? `ended (${record.endedReason}) · ${record.totalMs}ms`
    : `total ${record.totalMs}ms`;
  const header = `${heading} · ${clockTime(record.startedWallMs)} · ${outcome}`;
  const deltas = record.phases.map(({ deltaMs }) => `+${deltaMs}ms`);
  const sinceStart = record.phases.map(({ atMs }) => `(${atMs})`);
  const widest = (values: readonly string[]) => Math.max(0, ...values.map((value) => value.length));
  const phaseWidth = widest(record.phases.map(({ phase }) => phase));
  const deltaWidth = widest(deltas);
  const sinceWidth = widest(sinceStart);
  const steps = record.phases.map(
    ({ phase }, index) =>
      `${phase.padEnd(phaseWidth)}  ${deltas[index].padStart(deltaWidth)}  ${sinceStart[index].padStart(sinceWidth)}`
  );
  return [header, ...steps].join('\n');
}

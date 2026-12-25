import { DESKTOP_OFFLINE_CLOSE } from '../../../relay/lib/relay-close-codes.mjs';

type RemoteConnectionState = 'connecting' | 'syncing' | 'connected' | 'reconnecting';

/** Dispatched on window once the remote shim (re)connects and has synced. */
export const REMOTE_CONNECTION_READY_EVENT = 'mixdog:remote-connection-ready';
const REMOTE_CONNECTION_STATE_EVENT = 'mixdog:remote-connection-state';
const REMOTE_CONNECTION_INTERRUPTED_CODE = 'MIXDOG_REMOTE_CONNECTION_INTERRUPTED';

/** Manual retry from the connection chip. The shim reconnects on it exactly as
 *  it does on a foreground wake, so a user never has to wait out the backoff. */
export const REMOTE_WAKE_EVENT = 'mixdog:remote-wake';

/** The relay's close for a paired browser whose PC has no live leg — at
 *  connect, or after a parked browser outlived the PC's absence. Transient:
 *  it never touches the stored pairing (remote-pairing-recovery.ts). */
export const REMOTE_DESKTOP_OFFLINE_CLOSE = DESKTOP_OFFLINE_CLOSE;

type RemoteConnectionPhase =
  | 'approval'
  | 'registration'
  | 'websocket'
  | 'encryption'
  | 'sync'
  | 'connected'
  | 'background';
export type RemoteConnectionIssue =
  | 'registration-failed'
  | 'websocket-timeout'
  | 'websocket-error'
  | 'websocket-closed'
  | 'encryption-timeout'
  | 'frame-failed'
  | 'sync-failed'
  | 'state-gap'
  | 'sessions-gap'
  | 'agents-gap'
  | 'transcript-gap'
  | 'heartbeat-timeout';

// Connection diagnostics recorded on <html> data attributes for inspection;
// never shown on screen. Never copy arbitrary error messages, URLs, close
// reasons, credentials, or transcript data into them.
const DIAGNOSTIC_ERROR_NAMES = new Set([
  'Error',
  'TypeError',
  'RangeError',
  'SyntaxError',
  'OperationError',
  'InvalidStateError',
  'NotSupportedError',
  'DataError',
  'AbortError',
  'TimeoutError',
  'NetworkError',
  'RemoteConnectionInterruptedError',
]);
const DIAGNOSTIC_ERROR_MESSAGES = new Set([
  'View synchronization request is invalid.',
  'View synchronization is unavailable.',
  'Remote view was replaced during synchronization.',
  'Invalid view baseline.',
  'Invalid view baseline key.',
  'Invalid view baseline frame.',
  'View baseline is no longer available.',
  'Unexpected view baseline event.',
  'Relay encryption handshake was not established.',
  'Relay sent data before encryption was ready.',
  'Duplicate relay encryption challenge.',
  'Expected an encrypted relay frame.',
  'Rejected replayed relay frame.',
  'Invalid relay frame nonce.',
]);

// What one wait (a cold boot or a foreground wake) spent its time on, reported
// once to the desktop log when that wait ends in a transcript frame. Marks are
// fixed tokens only: phase, state and issue names, never error text.
const TIMELINE_MARK_LIMIT = 48;
let timeline: { cause: string; startedAt: number; marks: string[] } | null = null;

export function beginRemoteConnectionTimeline(cause: 'boot' | 'wake'): void {
  // A boot counts from navigation start, so bundle load is part of the wait.
  timeline = { cause, startedAt: cause === 'boot' ? 0 : performance.now(), marks: [] };
}

function markRemoteConnectionTimeline(label: string): void {
  if (!timeline || timeline.marks.length >= TIMELINE_MARK_LIMIT) return;
  timeline.marks.push(`${label}@${Math.round(performance.now() - timeline.startedAt)}`);
}

/** The pending wait's marks ending in `transcript@ms` (a transcript frame
 * ended it) or `resumed@ms` (a resumed sync left nothing to resend), or ''
 * when none. */
export function takeRemoteConnectionTimeline(end: 'transcript' | 'resumed' = 'transcript'): string {
  if (!timeline) return '';
  const { cause, startedAt, marks } = timeline;
  timeline = null;
  return [`cause=${cause}`, ...marks, `${end}@${Math.round(performance.now() - startedAt)}`].join(' ');
}

export function setRemoteConnectionPhase(phase: RemoteConnectionPhase): void {
  if (typeof document === 'undefined' || typeof window === 'undefined') return;
  const data = document.documentElement.dataset;
  if (data.mixdogRemotePhase === phase) return;
  markRemoteConnectionTimeline(`phase=${phase}`);
  data.mixdogRemotePhase = phase;
  // Synchronizing with the PC is proof it answered.
  if (phase === 'sync' || phase === 'connected') delete data.mixdogRemoteDesktop;
  window.dispatchEvent(new window.Event(REMOTE_CONNECTION_STATE_EVENT));
}

function diagnosticDetail(error: unknown): string {
  if (error === undefined) return '';
  const failure = error as { name?: unknown; message?: unknown } | null;
  const message = failure?.message;
  if (typeof message === 'string' && DIAGNOSTIC_ERROR_MESSAGES.has(message)) return message;
  const name = failure?.name;
  if (typeof name === 'string' && DIAGNOSTIC_ERROR_NAMES.has(name)) return name;
  return 'Error';
}

export function reportRemoteConnectionIssue(issue: RemoteConnectionIssue, error?: unknown, code?: number): void {
  if (typeof document === 'undefined' || typeof window === 'undefined') return;
  const detail = diagnosticDetail(error);
  markRemoteConnectionTimeline(`issue=${issue}${Number.isInteger(code) ? `:${code}` : ''}`);
  const data = document.documentElement.dataset;
  // The latest failure is the one that names the cause: only the relay's own
  // "PC offline" close says the PC is unreachable, and any other failure after
  // it means that is no longer known.
  if (issue === 'websocket-closed' && code === REMOTE_DESKTOP_OFFLINE_CLOSE) data.mixdogRemoteDesktop = 'offline';
  else delete data.mixdogRemoteDesktop;
  // Held until the state moves on: the retries of a failing sync keep the
  // state at 'syncing', and a new connection or a completed sync clears it.
  if (issue === 'sync-failed') data.mixdogRemoteSync = 'failed';
  data.mixdogRemoteError = [
    data.mixdogRemotePhase || 'approval',
    issue,
    ...(Number.isInteger(code) ? [`code=${code}`] : []),
    ...(detail ? [detail] : []),
  ].join(' / ');
  window.dispatchEvent(new window.Event(REMOTE_CONNECTION_STATE_EVENT));
}

export function remoteConnectionInterruptedError(): Error & { code: string } {
  const error = new Error('') as Error & { code: string };
  error.name = 'RemoteConnectionInterruptedError';
  error.code = REMOTE_CONNECTION_INTERRUPTED_CODE;
  return error;
}

export function isRemoteConnectionInterruptedError(error: unknown): boolean {
  return (error as { code?: unknown } | null)?.code === REMOTE_CONNECTION_INTERRUPTED_CODE;
}

/** What `ask` answers, asked again once the connection is back each time it is lost under it; `signal` ends the wait. */
export async function onceConnected<T>(ask: () => Promise<T>, signal: AbortSignal): Promise<T> {
  for (;;) {
    try {
      return await ask();
    } catch (error) {
      if (!isRemoteConnectionInterruptedError(error)) throw error;
    }
    // A newer connection may have synced before the interruption surfaced.
    if (currentRemoteConnectionState() !== 'connected' && !signal.aborted)
      await new Promise<void>((resolve) => {
        const settle = (): void => {
          window.removeEventListener(REMOTE_CONNECTION_READY_EVENT, settle);
          signal.removeEventListener('abort', settle);
          resolve();
        };
        window.addEventListener(REMOTE_CONNECTION_READY_EVENT, settle);
        signal.addEventListener('abort', settle);
      });
    signal.throwIfAborted();
  }
}

export function shouldRunRemoteHeartbeat(visibilityState: DocumentVisibilityState): boolean {
  return visibilityState === 'visible';
}

function isRemoteConnectionState(value: unknown): value is RemoteConnectionState {
  return value === 'connecting' || value === 'syncing' || value === 'connected' || value === 'reconnecting';
}

export function currentRemoteConnectionState(): RemoteConnectionState | null {
  if (typeof document === 'undefined') return null;
  const value = document.documentElement.dataset.mixdogRemoteConnection;
  return isRemoteConnectionState(value) ? value : null;
}

export function setRemoteConnectionState(state: RemoteConnectionState): void {
  if (typeof document === 'undefined' || typeof window === 'undefined') return;
  if (currentRemoteConnectionState() === state) return;
  markRemoteConnectionTimeline(`state=${state}`);
  document.documentElement.dataset.mixdogRemoteConnection = state;
  delete document.documentElement.dataset.mixdogRemoteSync;
  if (state === 'connected') {
    delete document.documentElement.dataset.mixdogRemoteDesktop;
    delete document.documentElement.dataset.mixdogRemoteStored;
  }
  if (state === 'connected' && document.documentElement.dataset.mixdogRemotePhase) {
    document.documentElement.dataset.mixdogRemotePhase = 'connected';
    delete document.documentElement.dataset.mixdogRemoteError;
  }
  window.dispatchEvent(new window.Event(REMOTE_CONNECTION_STATE_EVENT));
}

/** The page shows what this phone stored of its last visit (remote-stored-view.ts), and nothing of its PC yet: until this
 *  connection has synced, or its pairing ends. Nothing shown can be acted on meanwhile. */
export function isStoredViewShown(): boolean {
  return typeof document !== 'undefined' && document.documentElement.dataset.mixdogRemoteStored === '1';
}

export function markStoredViewShown(): void {
  document.documentElement.dataset.mixdogRemoteStored = '1';
  window.dispatchEvent(new window.Event(REMOTE_CONNECTION_STATE_EVENT));
}

/** The session goes on without a relay leg while its next is dialed (`lost`), or is carried again: the state stays as it is, but
 *  the link to the PC is down meanwhile. */
export function markRemoteLegLost(lost: boolean): void {
  if (typeof document === 'undefined' || typeof window === 'undefined') return;
  const data = document.documentElement.dataset;
  if ((data.mixdogRemoteLeg === 'lost') === lost) return;
  if (lost) data.mixdogRemoteLeg = 'lost';
  else delete data.mixdogRemoteLeg;
  window.dispatchEvent(new window.Event(REMOTE_CONNECTION_STATE_EVENT));
}

export function clearRemoteConnectionState(): void {
  if (typeof document === 'undefined' || typeof window === 'undefined') return;
  if (currentRemoteConnectionState() === null && !document.documentElement.dataset.mixdogRemotePhase) return;
  delete document.documentElement.dataset.mixdogRemoteConnection;
  delete document.documentElement.dataset.mixdogRemotePhase;
  delete document.documentElement.dataset.mixdogRemoteError;
  delete document.documentElement.dataset.mixdogRemoteDesktop;
  delete document.documentElement.dataset.mixdogRemoteSync;
  delete document.documentElement.dataset.mixdogRemoteLeg;
  delete document.documentElement.dataset.mixdogRemoteRedialAt;
  delete document.documentElement.dataset.mixdogRemoteStored;
  window.dispatchEvent(new window.Event(REMOTE_CONNECTION_STATE_EVENT));
}

/** When the shim's next dial leaves (epoch ms) while it waits out a backoff, or null once a dial is under way; the
 *  connection line counts down to it. */
export function setRemoteRedialAt(at: number | null): void {
  if (typeof document === 'undefined' || typeof window === 'undefined') return;
  const data = document.documentElement.dataset;
  const next = at === null ? undefined : String(Math.round(at));
  if (data.mixdogRemoteRedialAt === next) return;
  if (next === undefined) delete data.mixdogRemoteRedialAt;
  else data.mixdogRemoteRedialAt = next;
  window.dispatchEvent(new window.Event(REMOTE_CONNECTION_STATE_EVENT));
}

export function remoteRedialAt(): number | null {
  if (typeof document === 'undefined') return null;
  const at = Number(document.documentElement.dataset.mixdogRemoteRedialAt);
  return at > 0 ? at : null;
}

/** Why a boot had to go through approval, recorded on the boot timeline:
 *  no stored credential, no stored E2EE key, or a surface that may not hold one. */
export function markRemoteApprovalReason(reason: 'no-token' | 'no-key' | 'not-installed'): void {
  markRemoteConnectionTimeline(`approval=${reason}`);
}

/** Whether the link to the PC is down — the only thing the calm "Connecting…"
 *  indicator counts toward. Every redial ('connecting', 'reconnecting', a
 *  session's next leg) is; a view sync on a socket that is up is not — the
 *  transcript on screen stays readable — until that sync has failed. A cold
 *  boot has nothing on screen yet, so its sync counts too. */
export function isRemoteConnectionOutage(boot: boolean): boolean {
  const state = currentRemoteConnectionState();
  if (state === null) return false;
  if (state === 'reconnecting' || state === 'connecting') return true;
  if (document.documentElement.dataset.mixdogRemoteLeg === 'lost') return true;
  if (state === 'syncing') return boot || document.documentElement.dataset.mixdogRemoteSync === 'failed';
  return false;
}

/** The relay's latest answer was that the PC has no live leg (a parked notice or its 4002 close). */
export function isRemoteDesktopOffline(): boolean {
  return typeof document !== 'undefined' && document.documentElement.dataset.mixdogRemoteDesktop === 'offline';
}

/** The relay parked this phone because the PC currently has no live leg. */
export function markRemoteDesktopOffline(): void {
  if (typeof document === 'undefined' || typeof window === 'undefined') return;
  if (document.documentElement.dataset.mixdogRemoteDesktop === 'offline') return;
  markRemoteConnectionTimeline('desktop=offline');
  document.documentElement.dataset.mixdogRemoteDesktop = 'offline';
  window.dispatchEvent(new window.Event(REMOTE_CONNECTION_STATE_EVENT));
}

/** A manual retry: the PC's last reported absence stands only once the relay
 *  says so again. */
export function forgetRemoteDesktopOffline(): void {
  if (!isRemoteDesktopOffline()) return;
  delete document.documentElement.dataset.mixdogRemoteDesktop;
  window.dispatchEvent(new window.Event(REMOTE_CONNECTION_STATE_EVENT));
}

export function subscribeRemoteConnectionState(listener: () => void): () => void {
  if (typeof window === 'undefined') return () => {};
  // Released from the window it was added to, even after a rebind.
  const target = window;
  target.addEventListener(REMOTE_CONNECTION_STATE_EVENT, listener);
  return () => target.removeEventListener(REMOTE_CONNECTION_STATE_EVENT, listener);
}

/** Nothing the PC answers can reach the reader now: the page is hidden (and may be frozen), or its link is down. Never so in a
 *  window with no remote connection. */
export function isRemoteLinkAway(): boolean {
  if (currentRemoteConnectionState() === null) return false;
  return document.visibilityState === 'hidden' || isRemoteConnectionOutage(false);
}

export function subscribeRemoteLink(listener: () => void): () => void {
  if (typeof window === 'undefined' || typeof document === 'undefined') return () => {};
  const page = document;
  const unsubscribe = subscribeRemoteConnectionState(listener);
  page.addEventListener('visibilitychange', listener);
  return () => {
    unsubscribe();
    page.removeEventListener('visibilitychange', listener);
  };
}

/** The link is up and synced in front of the reader, or there is none any more (`clearRemoteConnectionState`): nothing is left
 *  to wait for, and what is asked then answers or fails by itself. */
const isRemoteLinkSettled = (): boolean => {
  const state = currentRemoteConnectionState();
  return state === null || (state === 'connected' && !isRemoteLinkAway());
};

/** Follows the link while a read is out. `lost`: it was away at any moment since, or the read's own `error` says it was cut
 *  (which can come before the connection's state does): a refusal or a silence then says nothing of the read. */
export function watchRemoteLink(): { lost(error?: unknown): boolean; stop(): void } {
  let lost = isRemoteLinkAway();
  const stop = subscribeRemoteLink(() => {
    lost ||= isRemoteLinkAway();
  });
  return {
    lost: (error) => lost || (currentRemoteConnectionState() !== null && isRemoteConnectionInterruptedError(error)),
    stop,
  };
}

/** Calls `listener` once, as soon as the link is settled: now, if it is. */
export function whenRemoteLinkSettled(listener: () => void): () => void {
  if (isRemoteLinkSettled()) {
    listener();
    return () => {};
  }
  const stop = subscribeRemoteLink(() => {
    if (!isRemoteLinkSettled()) return;
    stop();
    listener();
  });
  return stop;
}

/** A timeout for an answer of the PC: it does not run while the link is away, and has its full length again once it is back.
 *  In a window with no remote connection it is a plain timeout. */
export function setRemoteLinkTimeout(run: () => void, ms: number): () => void {
  let timer: number | undefined;
  const clear = (): void => {
    if (timer !== undefined) window.clearTimeout(timer);
    timer = undefined;
  };
  const arm = (): void => {
    timer = window.setTimeout(() => {
      unfollow();
      run();
    }, ms);
  };
  const unfollow = subscribeRemoteLink(() => {
    if (isRemoteLinkAway()) clear();
    else if (timer === undefined && isRemoteLinkSettled()) arm();
  });
  if (!isRemoteLinkAway()) arm();
  return () => {
    unfollow();
    clear();
  };
}

/** Calls `listener` when what failed for want of the PC can be asked again: the link is up after an outage (a resumed session
 *  dispatches no ready event), or the page is shown again with the link up (its timers ran out while it was frozen). */
export function subscribeRemoteReturn(listener: () => void): () => void {
  if (typeof window === 'undefined' || typeof document === 'undefined') return () => {};
  const page = document;
  const linkUp = (): boolean => currentRemoteConnectionState() === 'connected' && !isRemoteConnectionOutage(false);
  let down = !linkUp();
  const stateChanged = (): void => {
    if (isRemoteConnectionOutage(false)) down = true;
    if (!down || !linkUp()) return;
    down = false;
    listener();
  };
  const shown = (): void => {
    if (page.visibilityState === 'visible' && linkUp()) listener();
  };
  const unsubscribe = subscribeRemoteConnectionState(stateChanged);
  page.addEventListener('visibilitychange', shown);
  return () => {
    unsubscribe();
    page.removeEventListener('visibilitychange', shown);
  };
}

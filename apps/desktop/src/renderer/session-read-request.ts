import { defaultSessionLaneStore } from './session-lane-store';
import {
  currentRemoteConnectionState,
  setRemoteLinkTimeout,
  subscribeRemoteConnectionState,
} from './remote-connection-state';
import { isRemoteHostRenderer } from './remote-ui-projection';
import { TRANSCRIPT_READ_TIMEOUT_MS } from '../shared/transcript-read-policy';
import { beginSessionReadTrace, reportSessionRead, settleSessionReadTrace } from './session-read-diagnostics';
import { hasVisibleSessionRegistration, isVisibleSession, subscribeVisibleSessionIds } from './use-visible-sessions';

// Coalesce reads only within their interactive deadline. Late frames remain
// usable, but a hung IPC must not capture every subsequent Retry gesture.
const sessionReadsInFlight = new Map<string, Promise<boolean>>();
// In-flight reads started at boot, before the host is known to be ready.
const speculativeReads = new Set<string>();
const MAX_SESSION_READ_ATTEMPTS = 3;

/** The core-direct desktop activates committed views through setVisibleSessions. The relay shim retains its view-sync path. */
export function usesVisibleSessionActivation(): boolean {
  return !isRemoteHostRenderer() && typeof window.mixdogDesktop?.previewSession === 'function';
}

const previewsInFlight = new Map<string, Promise<boolean>>();

/** A preview can seed the paint cache, but must never fall back to a runtime-opening read. */
export function previewSessionTranscript(sessionId: string): Promise<boolean> {
  if (!sessionId || !usesVisibleSessionActivation()) return Promise.resolve(false);
  if (hasVisibleSessionRegistration() && !isVisibleSession(sessionId)) return Promise.resolve(false);
  if (defaultSessionLaneStore.get(sessionId)) return Promise.resolve(true);
  const pending = previewsInFlight.get(sessionId);
  if (pending) return pending;
  const read = window.mixdogDesktop?.previewSession;
  if (!read) return Promise.resolve(false);
  let timer = 0;
  let cancelled = false;
  let resolveCancel: ((value: null) => void) | null = null;
  const deadline = new Promise<null>((resolve) => {
    timer = window.setTimeout(() => resolve(null), TRANSCRIPT_READ_TIMEOUT_MS);
  });
  const aborted = new Promise<null>((resolve) => {
    resolveCancel = resolve;
  });
  let request: Promise<boolean> | null = null;
  let stopWatchingVisibility: (() => void) | null = null;
  const cleanup = (): void => {
    window.clearTimeout(timer);
    stopWatchingVisibility?.();
    stopWatchingVisibility = null;
    if (request && previewsInFlight.get(sessionId) === request) previewsInFlight.delete(sessionId);
  };
  const cancel = (): void => {
    if (cancelled) return;
    cancelled = true;
    cleanup();
    resolveCancel?.(null);
  };
  stopWatchingVisibility = subscribeVisibleSessionIds((visible) => {
    if (!visible.has(sessionId)) cancel();
  });
  request = Promise.race([Promise.resolve().then(() => (cancelled ? null : read(sessionId))), deadline, aborted])
    .then(
      (snapshot) => {
        if (cancelled || !snapshot) return false;
        if (hasVisibleSessionRegistration() && !isVisibleSession(sessionId)) return false;
        defaultSessionLaneStore.seedPreview(sessionId, snapshot);
        return Boolean(defaultSessionLaneStore.get(sessionId));
      },
      () => false
    )
    .finally(cleanup);
  previewsInFlight.set(sessionId, request);
  return request;
}

function authoritativeLane(sessionId: string) {
  const lane = defaultSessionLaneStore.get(sessionId);
  return lane?.transcriptPreview ? null : lane;
}

function laneHasTranscript(sessionId: string): boolean {
  const lane = authoritativeLane(sessionId);
  return Boolean(lane && Array.isArray(lane.items) && lane.items.length > 0);
}

/** A pane can open a session the Agents surface already observes, without changing the visible subscription set. A lane
 *  cached from before the session was shown is not current until a frame says so: the delivered frame is asked for too. */
export function recoverCachedSessionFrame(sessionId: string): void {
  if (!defaultSessionLaneStore.liveSessionIds().has(sessionId)) {
    window.mixdogDesktop?.resyncSessionState?.(sessionId, { cachedOnly: true });
  }
}

function linkSyncPending(): boolean {
  const state = currentRemoteConnectionState();
  return isRemoteHostRenderer() && state !== null && state !== 'connected';
}

/** Resolves when the link has synced, or as soon as `release` aborts — the
 *  state listener is gone either way. */
function linkSynced(release: AbortSignal): Promise<void> {
  return new Promise((resolve) => {
    const done = () => {
      stop();
      release.removeEventListener('abort', done);
      resolve();
    };
    const stop = subscribeRemoteConnectionState(() => {
      if (!linkSyncPending()) done();
    });
    release.addEventListener('abort', done, { once: true });
  });
}

/** What one in-flight read shares between everyone who asked for it. */
interface ReadState {
  /** A refresh joined (or started) it: the lane it finds is not enough. */
  needsFetch: boolean;
  /** Someone asked without a signal and never goes away. */
  permanent: boolean;
  /** Askers whose signal is still live. */
  holders: number;
  /** The link-sync wait, while the read is parked in it. */
  waiting: AbortController | null;
  /** Nobody wants it any more: it is no longer joinable and will not fetch. */
  abandoned: boolean;
  /** Take the read out of the joinable maps (identity-guarded). */
  unlist(): void;
  /** Ends the read unanswered, its deadline with it. */
  end(): void;
}
const readStates = new Map<string, ReadState>();

/** Count an asker. When the last one's signal aborts, a read parked behind the
 *  link sync is released, and so is a remote page's fetch: its deadline pauses
 *  with the link, so one that never settles would follow it for good. */
function holdRead(state: ReadState, signal: AbortSignal | undefined): void {
  if (!signal) {
    state.permanent = true;
    return;
  }
  if (signal.aborted) return;
  state.holders += 1;
  signal.addEventListener(
    'abort',
    () => {
      state.holders -= 1;
      if (state.permanent || state.holders > 0) return;
      if (!state.waiting && currentRemoteConnectionState() === null) return;
      // Unlisted BEFORE the wait is released: an asker arriving from here on
      // (a remount, in this task or a later one) starts a read of its own
      // instead of joining one that is already ending without a fetch.
      state.abandoned = true;
      state.unlist();
      state.waiting?.abort();
      state.end();
    },
    { once: true }
  );
}

type SessionReader = NonNullable<NonNullable<typeof window.mixdogDesktop>['prefetchSession']>;

async function fetchSessionWithRetries(
  sessionId: string,
  readSession: SessionReader,
  traceId: string,
  expired: () => boolean,
  retry: boolean
): Promise<boolean> {
  for (let attempt = 1; attempt <= MAX_SESSION_READ_ATTEMPTS; attempt += 1) {
    if (expired()) return false;
    let accepted = false;
    const startedAt = performance.now();
    try {
      // The user's Retry is one request: a repeat of this read is an ordinary one.
      const request =
        retry && attempt === 1
          ? readSession(sessionId, undefined, traceId, { retry: true })
          : readSession(sessionId, undefined, traceId);
      accepted = (await Promise.resolve(request)) === true;
      if (expired()) return false;
      reportSessionRead(
        sessionId,
        'request-result',
        {
          attempt,
          accepted,
          durationMs: performance.now() - startedAt,
          hasLane: defaultSessionLaneStore.get(sessionId) !== null,
        },
        traceId
      );
    } catch {
      if (expired()) return false;
      reportSessionRead(
        sessionId,
        'request-failed',
        {
          attempt,
          durationMs: performance.now() - startedAt,
        },
        traceId
      );
    }
    if (accepted) {
      if (!authoritativeLane(sessionId)) {
        try {
          window.mixdogDesktop?.resyncSessionState?.(sessionId);
        } catch {
          // A closed bridge remains recoverable through the pane's Retry UI.
        }
      }
      return true;
    }
    if (attempt < MAX_SESSION_READ_ATTEMPTS) {
      await new Promise<void>((resolve) => window.setTimeout(resolve, 120));
    }
  }
  return false;
}

/** `speculative`: a read started before any pane asked for the session (renderer
 *  boot). A pane that joins it never inherits its failure: the pane starts its
 *  own read when the speculative one ends without a lane.
 *  `signal`: the asker went away (a pane unmounted); a read nobody else wants is
 *  dropped while it still waits for the link.
 *  `retry`: the user's Retry. It is a request of its own, told to the host as
 *  such: it joins no read in flight and the lane it finds is not enough. */
export function requestSessionRead(
  sessionId: string,
  {
    refresh = false,
    speculative = false,
    retry = false,
    signal,
  }: { refresh?: boolean; speculative?: boolean; retry?: boolean; signal?: AbortSignal } = {}
): Promise<boolean> {
  if (!sessionId) return Promise.resolve(false);
  if (speculative && usesVisibleSessionActivation()) return previewSessionTranscript(sessionId);
  if (!refresh && !retry && laneHasTranscript(sessionId)) return Promise.resolve(true);
  const inFlight = retry ? undefined : sessionReadsInFlight.get(sessionId);
  if (inFlight) {
    reportSessionRead(sessionId, 'request-joined');
    const joined = readStates.get(sessionId);
    if (joined) {
      // A refresh joining a read that still waits for the link must fetch: the
      // lane the sync lands is exactly what the refresh doubts.
      if (refresh) joined.needsFetch = true;
      holdRead(joined, signal);
    }
    // The in-flight entry is cleared before this continuation runs, so the
    // retry below is a new request, not a join of the failed one.
    return speculative || !speculativeReads.has(sessionId)
      ? inFlight
      : inFlight.then((accepted) => accepted || requestSessionRead(sessionId, { refresh, signal }));
  }
  const readSession = window.mixdogDesktop?.prefetchSession;
  if (typeof readSession !== 'function') return Promise.resolve(false);
  defaultSessionLaneStore.start();
  const traceId = beginSessionReadTrace(sessionId);
  const state: ReadState = {
    needsFetch: refresh || retry,
    permanent: false,
    holders: 0,
    waiting: null,
    abandoned: false,
    unlist: () => {},
    end: () => {},
  };
  holdRead(state, signal);
  let expired = false;
  let stopTimer = (): void => undefined;
  const deadline = new Promise<boolean>((resolve) => {
    state.end = () => {
      stopTimer();
      resolve(false);
    };
    stopTimer = setRemoteLinkTimeout(() => {
      expired = true;
      state.waiting?.abort();
      reportSessionRead(
        sessionId,
        'wait-expired',
        {
          hasLane: defaultSessionLaneStore.get(sessionId) !== null,
        },
        traceId
      );
      resolve(false);
    }, TRANSCRIPT_READ_TIMEOUT_MS);
  });
  const operation = (async () => {
    if (!state.needsFetch && linkSyncPending()) {
      if (!state.permanent && state.holders <= 0) return false;
      const waiting = new AbortController();
      state.waiting = waiting;
      await linkSynced(waiting.signal);
      state.waiting = null;
      if (expired || state.abandoned) return false;
      if (!state.needsFetch && laneHasTranscript(sessionId)) return true;
    }
    return fetchSessionWithRetries(sessionId, readSession, traceId, () => expired || state.abandoned, retry);
  })();
  const request = Promise.race([operation, deadline]).finally(() => {
    stopTimer();
    state.waiting?.abort();
  });
  const unlist = () => {
    if (sessionReadsInFlight.get(sessionId) !== request) return;
    sessionReadsInFlight.delete(sessionId);
    readStates.delete(sessionId);
    speculativeReads.delete(sessionId);
  };
  state.unlist = unlist;
  sessionReadsInFlight.set(sessionId, request);
  readStates.set(sessionId, state);
  if (speculative) speculativeReads.add(sessionId);
  void request.finally(() => {
    unlist();
    settleSessionReadTrace(sessionId, traceId, defaultSessionLaneStore.get(sessionId) !== null);
  });
  return request;
}

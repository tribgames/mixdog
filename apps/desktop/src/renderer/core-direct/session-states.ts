import type { DesktopSessionStateUpdate } from '../../shared/contract';
import { filterSessionIds, isSessionId, requiredSessionIds } from '../../shared/desktop-state';
import {
  createSessionReadWindow,
  releaseHiddenSessionStateEntries,
  shouldPublishSessionState,
} from '../../main/state-delta';
import { reportTranscriptRead } from '../../shared/transcript-read-diagnostics';
import { emitReadDiagnostic, forgetHiddenBackoffs, reportSessionEntry } from '../session-read-diagnostics';
import type { SessionLanes } from './api-sessions.ts';
import type { DirectContext } from './context.ts';
import { withDirectErrors } from './errors.ts';

/** A read's frame travels the session feed while its reply travels the request, so the reply can land first and close the read
 *  window; the frame still carries the read's trace id and is admitted for this long. */
const REQUESTED_READ_FRAME_GRACE_MS = 10_000;
/** One in-flight resync per session; the next frame or this timeout ends it. */
const SESSION_RECOVERY_COALESCE_MS = 3_000;

type StateListener = (update: DesktopSessionStateUpdate) => void;

/** The session states this window is shown: the visible set, the reads it asked for and the resyncs in flight decide which
 *  frames of the session lane reach the page. */
export function createSessionStates(connection: DirectContext['connection'], lanes: SessionLanes) {
  const { service, session, onAttached } = lanes;
  const visible = new Set<string>();
  const reads = createSessionReadWindow();
  const readTraces = new Map<string, { sessionId: string; timer: ReturnType<typeof setTimeout> }>();
  const recoveries = new Map<string, ReturnType<typeof setTimeout>>();
  const latest = new Map<string, Omit<DesktopSessionStateUpdate, 'readTraceId'>>();
  /** Per session, the setup change a frame published to the page carried. */
  const delivered = new Map<string, string>();
  const stateListeners = new Set<StateListener>();
  let visibleVersion = 0;

  const takeRecovery = (sessionId: string): boolean => {
    const timer = recoveries.get(sessionId);
    if (timer === undefined) return false;
    clearTimeout(timer);
    recoveries.delete(sessionId);
    return true;
  };
  /** True once for the frame answering a read this window requested. */
  const takeReadTrace = (sessionId: string, traceId: string | undefined): boolean => {
    if (!sessionId || !traceId) return false;
    const pending = readTraces.get(traceId);
    if (!pending || pending.sessionId !== sessionId) return false;
    clearTimeout(pending.timer);
    readTraces.delete(traceId);
    return true;
  };
  const rememberReadTrace = (traceId: string, sessionId: string): void => {
    const previous = readTraces.get(traceId);
    if (previous) clearTimeout(previous.timer);
    readTraces.set(traceId, {
      sessionId,
      timer: setTimeout(() => readTraces.delete(traceId), REQUESTED_READ_FRAME_GRACE_MS),
    });
  };
  const requestRecovery = (sessionId: string): void => {
    if (recoveries.has(sessionId)) return;
    recoveries.set(
      sessionId,
      setTimeout(() => recoveries.delete(sessionId), SESSION_RECOVERY_COALESCE_MS)
    );
    session.requestSessionStateResync(sessionId);
  };
  const emit = (update: DesktopSessionStateUpdate): void => {
    for (const listener of [...stateListeners]) listener(update);
  };
  const receive = (update: DesktopSessionStateUpdate): void => {
    const sessionId = String(update.sessionId || '');
    const answersRecovery = sessionId ? takeRecovery(sessionId) : false;
    const answersRead = takeReadTrace(sessionId, update.readTraceId) || answersRecovery;
    if (!sessionId || (!answersRead && !shouldPublishSessionState(sessionId, update.snapshot, visible, reads))) {
      reportTranscriptRead(sessionId, update.readTraceId, 'ipc-hidden', {}, emitReadDiagnostic);
      return;
    }
    if (update.snapshot && !answersRead && service.isReleasingThread(sessionId)) return;
    if (update.snapshot === null) {
      latest.delete(sessionId);
      emit(update);
      return;
    }
    const { readTraceId, ...baseline } = update;
    latest.set(sessionId, baseline);
    const setupRequest = (update.snapshot as { setupUiRequest?: { id?: unknown } } | undefined)?.setupUiRequest?.id;
    if (typeof setupRequest === 'string' && setupRequest) delivered.set(sessionId, setupRequest);
    reportTranscriptRead(sessionId, readTraceId, 'ipc-send', {}, emitReadDiagnostic);
    emit(update);
  };
  session.subscribeSessionStates(receive);
  onAttached((id) => {
    if (!visible.has(id) || latest.get(id)?.frameSource === 'live') return;
    const client = connection.protocolClient();
    const subscription = client?.threadSubscription(id);
    if (subscription?.followed) {
      if (subscription.snapshotPending) reportSessionEntry(id, 'follow-snapshot');
      if (subscription.replayPending) reportSessionEntry(id, 'follow-replay');
      session.requestSessionStateResync(id);
    }
  });
  /** Whether the session's frames reach the page. */
  const interested = (sessionId: string): boolean =>
    visible.has(sessionId) ||
    reads.has(sessionId) ||
    recoveries.has(sessionId) ||
    [...readTraces.values()].some((pending) => pending.sessionId === sessionId);
  session.setInterest(interested);
  // The page claims a setup change only from a frame of its session. A change the core told this window of, for a session
  // whose frames do not reach the page (a subscription kept a while after its pane closed), and that no frame brought, is one
  // the page cannot claim: declined once, so the core answers it instead of waiting for a claim that will not come. A change
  // told before the window has registered what it shows is decided when it does, and again at each registration after.
  let shownKnown = false;
  const asked = new Map<string, string>();
  const declined = new Map<string, string>();
  const decide = (sessionId: string, requestId: string): void => {
    if (!shownKnown || interested(sessionId) || delivered.get(sessionId) === requestId) return;
    if (declined.get(sessionId) === requestId) return;
    declined.set(sessionId, requestId);
    connection.notify('setup/declined', { id: requestId });
  };
  connection.onStoreChange((change) => {
    const sessionId = change.type === 'thread' ? change.threadId : undefined;
    if (!sessionId) return;
    if (change.replayComplete) reportSessionEntry(sessionId, 'follow-replayed');
    const fields = connection.protocolClient()?.store.thread(sessionId)?.state.fields as
      | { setupUiRequest?: { id?: unknown } }
      | undefined;
    const requestId = fields?.setupUiRequest?.id;
    if (typeof requestId !== 'string' || !requestId) {
      asked.delete(sessionId);
      declined.delete(sessionId);
      delivered.delete(sessionId);
      return;
    }
    asked.set(sessionId, requestId);
    decide(sessionId, requestId);
  });

  return {
    subscribe(listener: StateListener): () => void {
      stateListeners.add(listener);
      return () => void stateListeners.delete(listener);
    },
    /** Runs a read the window asked for: the frame it publishes passes the visibility filter even when no pane shows the session yet. */
    read<T>(sessionId: string, traceId: string | undefined, run: () => Promise<T>): Promise<T> {
      if (traceId) rememberReadTrace(traceId, sessionId);
      return reads.run(sessionId, run);
    },
    async setVisible(sessionIds: unknown): Promise<boolean> {
      const ids = requiredSessionIds(sessionIds);
      visible.clear();
      for (const id of ids) visible.add(id);
      forgetHiddenBackoffs(visible);
      shownKnown = true;
      for (const [sessionId, requestId] of asked) decide(sessionId, requestId);
      const released = releaseHiddenSessionStateEntries(visible, [latest], (sessionId) =>
        emit({ sessionId, snapshot: null } as unknown as DesktopSessionStateUpdate)
      );
      if (released.length > 0) {
        globalThis.window?.mixdogDesktop?.perfLog?.(
          `[mixdog-lane] baseline released count=${released.length} visible=${ids.length} ids=${released
            .slice(0, 6)
            .map((sessionId) => sessionId.slice(-8))
            .join(',')}`
        );
      }
      return (
        (await withDirectErrors(
          service.call<unknown>('setVisibleSessions', [filterSessionIds(ids), ++visibleVersion])
        )) === true
      );
    },
    resync(sessionId: unknown, options?: { cachedOnly?: boolean; fresh?: boolean }): Promise<boolean> | undefined {
      const id = String(sessionId || '');
      if (!isSessionId(id) || session.transcriptPending(id)) return;
      const held = latest.get(id);
      if (options?.cachedOnly) {
        if (visible.has(id) && held?.frameSource === 'live') receive(held);
        return;
      }
      // `fresh`: the existing fold projected anew, with no transcript fetched (the held frame may show a request the client
      // no longer holds). Without a fold nothing is published; one bounded read is attempted, which no caller waits on.
      if (options?.fresh) {
        session.requestSessionStateResync(id);
        if (latest.get(id) !== held) return Promise.resolve(true);
        return Promise.race([
          session.prefetchSession(id).catch(() => false),
          new Promise<boolean>((resolve) => setTimeout(resolve, SESSION_RECOVERY_COALESCE_MS, false)),
        ]);
      }
      if (held) receive(held);
      else requestRecovery(id);
    },
  };
}

import type { ProtocolClient, SessionFold } from '../../../../packages/protocol-client/src/index.ts';
import { subscribeFramedSessionStates } from '../../../../packages/protocol-client/src/index.ts';
import type {
  DesktopSessionLaneEnd,
  DesktopSessionStateUpdate,
  DesktopStreamPosition,
  SessionSnapshot,
} from '../shared/contract';
import { advanceSnapshotRevision, snapshotRevisionFor } from '../shared/core-lanes/snapshot-revision';

type Client = ProtocolClient<SessionFold>;
let nextCatchUpRevision = 0;

export interface SessionStateFollower {
  /** The thread was deleted (the answer to this client's own delete): its lane ends as gone, shown or released. */
  gone(threadId: string): void;
  /** The view settled: each shown thread the client no longer follows ends as unloaded. */
  sweep(): void;
  /** Publishes the thread's current state again (the feed has nothing new to publish); false when the client does not fold it. */
  republish(threadId: string): boolean;
  /** Hold publications while away; release them at the confirmed wake head. */
  catchUp(holding: boolean, threadId?: string): void;
  /** A publication of the thread is held: the page was away and its wake is not confirmed, or it waits on its resume. */
  pending(threadId: string): boolean;
  /** This client is replaced or the page closes: nothing of it is published after this. */
  stop(): void;
}

export function followSessionStates(
  client: Client,
  options: {
    publish(update: DesktopSessionStateUpdate): void;
    /** The state as the page is shown it (the remote channel's session laid over it). */
    decorate(state: unknown): SessionSnapshot;
    /** The current state of a thread this client folds (`sessionStateOf`). */
    stateOf(threadId: string): unknown;
    /** `pending` may have changed for some thread: told after what it released is published. */
    onPendingChange?(): void;
  }
): SessionStateFollower {
  // Threads whose lane is live on the page, and threads the page was shown and that ended as unloaded (their baseline is kept).
  const shown = new Set<string>();
  const released = new Set<string>();
  let stopped = false;
  const end = (threadId: string, laneEnd: DesktopSessionLaneEnd): void => {
    options.publish({
      sessionId: threadId,
      snapshot: null as unknown as SessionSnapshot,
      frameSource: 'live',
      laneEnd,
    });
  };
  const decorated = new WeakMap<SessionFold, { revision: number | undefined; snapshot: SessionSnapshot }>();
  const fallbackRevisions = new Map<string, number>();
  const catchUpRevisions = new Map<string, number>();
  const deferred = new Map<string, { replay: boolean; buffered: boolean; waiting: boolean }>();
  const observed = new Map<string, object>();
  // Threads held when the connection dropped: their catch-up now comes with the restored subscription.
  const resuming = new Set<string>();
  let caughtUp: Set<string> | undefined;
  const holding = (id: string): boolean => caughtUp !== undefined && !caughtUp.has(id);
  const positionOf = (threadId: string): DesktopStreamPosition | undefined => {
    const entry = client.store.thread(threadId);
    return entry ? { epoch: entry.feed.epoch, seq: entry.feed.seq, order: entry.order } : undefined;
  };
  const revisionOf = (threadId: string): number | undefined => {
    const origin = client.store.thread(threadId)?.state.origin;
    return origin ? snapshotRevisionFor(origin) : fallbackRevisions.get(threadId);
  };
  const advanceThreadRevision = (threadId: string): void => {
    const origin = client.store.thread(threadId)?.state.origin;
    const nextRev = advanceSnapshotRevision(origin);
    if (!origin) fallbackRevisions.set(threadId, nextRev);
  };
  const defer = (threadId: string) => {
    const due = deferred.get(threadId) ?? { replay: false, buffered: false, waiting: false };
    deferred.set(threadId, due);
    return due;
  };
  const show = (threadId: string, state?: unknown, streamPosition?: DesktopStreamPosition): boolean => {
    if (stopped) return false;
    const sub = client.threadSubscription(threadId);
    const entry = client.store.thread(threadId);
    if (!sub.followed || !entry) return false;
    observed.set(threadId, entry.feed);
    if (
      holding(threadId) ||
      sub.restoring ||
      sub.replayPending ||
      sub.snapshotPending ||
      !client.feedPosition(threadId)
    ) {
      const due = defer(threadId);
      // A joined/forced resume can settle with the subscription unchanged, without another store change.
      if (!holding(threadId) && !sub.restoring && sub.snapshotPending && !due.waiting) {
        due.waiting = true;
        const settled = (): void => {
          if (deferred.get(threadId) !== due) return;
          due.waiting = false;
          show(threadId);
        };
        void client.whenThreadSettled(threadId).then(settled, settled);
      }
      return true;
    }
    const due = deferred.get(threadId);
    const refresh = due !== undefined || state === undefined;
    if (refresh) {
      state = options.stateOf(threadId);
      if (state === undefined) return false;
      streamPosition = positionOf(threadId);
    }
    // Only a real restore reconciles accepted prompts. A surviving feed merely skipped historical paints.
    if (due?.replay) advanceThreadRevision(threadId);
    else if (due?.buffered) catchUpRevisions.set(threadId, ++nextCatchUpRevision);
    deferred.delete(threadId);
    shown.add(threadId);
    released.delete(threadId);
    const snapshotRevision = revisionOf(threadId);
    const catchUpRevision = catchUpRevisions.get(threadId);
    // A position-only callback may reuse a projection from before the approval book was reconciled.
    const cached = refresh ? undefined : decorated.get(entry.state);
    let snapshot = cached && cached.revision === snapshotRevision ? cached.snapshot : undefined;
    if (!snapshot) {
      const base = options.decorate(state);
      if (base) {
        snapshot = {
          ...base,
          ...(snapshotRevision !== undefined ? { snapshotRevision } : {}),
          ...(catchUpRevision !== undefined ? { catchUpRevision } : {}),
        } as SessionSnapshot;
      } else {
        snapshot = base;
      }
      decorated.set(entry.state, { revision: snapshotRevision, snapshot });
    }
    options.publish({
      sessionId: threadId,
      snapshot,
      frameSource: 'live',
      ...(streamPosition ? { streamPosition } : {}),
    });
    const resumed = resuming.delete(threadId);
    if (due || resumed) options.onPendingChange?.();
    return true;
  };
  const forget = (threadId: string): void => {
    caughtUp?.delete(threadId);
    const resumed = resuming.delete(threadId);
    if (deferred.delete(threadId) || resumed) options.onPendingChange?.();
    observed.delete(threadId);
    catchUpRevisions.delete(threadId);
    fallbackRevisions.delete(threadId);
  };
  const unload = (threadId: string): void => {
    forget(threadId);
    if (!shown.delete(threadId)) return;
    released.add(threadId);
    end(threadId, 'unloaded');
  };
  const gone = (threadId: string): void => {
    if (stopped) return;
    forget(threadId);
    const known = shown.delete(threadId);
    if (!released.delete(threadId) && !known) return;
    end(threadId, 'gone');
  };
  const heard = (threadId: string, state: unknown, position: DesktopStreamPosition): void => {
    show(threadId, state, position);
  };
  // A fold replaces its stamp even for positioned records at the same seq. Approval touches keep it.
  const offReplayBefore = client.store.subscribe((change) => {
    if (stopped || change.type !== 'thread') return;
    const id = change.threadId;
    const feed = client.store.thread(id)?.feed;
    if (!feed || !client.threadSubscription(id).followed) return;
    const before = observed.get(id);
    observed.set(id, feed);
    if (change.replayComplete) defer(id).replay = true;
    if (holding(id)) defer(id).buffered ||= !!before && before !== feed;
  });
  const offFrames = subscribeFramedSessionStates(client, () => undefined, heard, heard);
  const offLost = client.store.subscribe((change) => {
    if (stopped) return;
    if (change.type === 'thread') {
      // Replay can end on a note that produces no frame.
      if (change.replayComplete && deferred.has(change.threadId)) show(change.threadId);
      return;
    }
    if (change.type !== 'subscription' || change.feedId === 'app') return;
    const id = change.feedId;
    if (change.state === 'lost') return gone(id);
    if (change.state === 'cancelled') return unload(id);
    const sub = client.threadSubscription(id);
    if (sub.followed && !sub.snapshotPending && !sub.replayPending) {
      defer(id).replay = true;
      show(id);
    }
  });
  const offDeleted = client.on((event) => {
    if (event.type === 'status' && event.status.state !== 'ready' && (caughtUp || deferred.size)) {
      for (const id of observed.keys()) if (holding(id) || deferred.has(id)) resuming.add(id);
      caughtUp = undefined;
      deferred.clear();
      options.onPendingChange?.();
    }
    const note = event.type === 'notification' ? event.notification : undefined;
    const threadId = (note?.params as { threadId?: unknown } | undefined)?.threadId;
    if (note?.method === 'thread/deleted' && typeof threadId === 'string') gone(threadId);
  });
  return {
    gone,
    sweep() {
      if (stopped) return;
      for (const threadId of observed.keys()) if (!client.threadSubscription(threadId).followed) unload(threadId);
    },
    republish(threadId) {
      return show(threadId);
    },
    catchUp(pending, threadId) {
      if (stopped) return;
      if (pending) {
        caughtUp = new Set();
        options.onPendingChange?.();
        return;
      }
      if (!caughtUp) return;
      if (threadId !== undefined) caughtUp.add(threadId);
      else caughtUp = undefined;
      for (const id of threadId === undefined ? [...deferred.keys()] : [threadId]) {
        if (!deferred.has(id)) continue;
        if (client.threadSubscription(id).followed) show(id);
        else unload(id);
      }
      options.onPendingChange?.();
    },
    pending(threadId) {
      return !stopped && (holding(threadId) || deferred.has(threadId) || resuming.has(threadId));
    },
    stop() {
      stopped = true;
      caughtUp = undefined;
      shown.clear();
      released.clear();
      deferred.clear();
      resuming.clear();
      observed.clear();
      catchUpRevisions.clear();
      fallbackRevisions.clear();
      offReplayBefore();
      offFrames();
      offLost();
      offDeleted();
    },
  };
}

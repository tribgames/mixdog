import { useEffect, useId, useSyncExternalStore } from 'react';
import type { DesktopModelSelection, DesktopStreamPosition } from '../shared/contract';
import { mergeRoutePreference } from './app-route-preference';
import { defaultSessionLaneStore, useSessionLaneStreamPosition } from './session-lane-store';

type SessionLaneStoreApi = typeof defaultSessionLaneStore;

type RouteModel = Pick<DesktopModelSelection, 'provider' | 'model'>;

type PendingSelection = {
  token: number;
  sessionId: string;
  /** `fields`: a change to the model `selection` names, carrying only the fields it sets; it applies only while the
   *  session's stored route is that model. `route`: a pick of another model, carrying its whole route. */
  kind: 'fields' | 'route';
  selection: DesktopModelSelection;
  /** Set once the call answered: the stream position that ends the preview. */
  mark: DesktopStreamPosition | null;
};

const sameModel = (a: RouteModel, b: RouteModel) => a.provider === b.provider && a.model === b.model;

/** What a call that just answered waits for on the session's stream: the position its connection has received on the feed,
 *  measured as the lane measures what it shows (the protocol client's positions: nothing of the lane's own history is read, so
 *  a publication between the answer and this read cannot make it unreachable). Null without a followed session. */
export async function streamMarkAfterCall(sessionId: string | undefined): Promise<DesktopStreamPosition | null> {
  if (!sessionId) return null;
  return window.mixdogDesktop.sessionStreamPosition(sessionId);
}

/** The pick of each conversation still being previewed, by session: every picker of a conversation and its
 *  commands read and add to the same one, so a quick second change builds on the first. An answered pick is kept
 *  only while something reads its session (only a reader sees the stream reach its mark); one still waiting for its
 *  call is kept until the call settles. */
const pendingSelections = new Map<string, PendingSelection>();
const pendingListeners = new Set<() => void>();
const readers = new Map<string, number>();
let sequence = 0;

function publishPending(): void {
  for (const listener of [...pendingListeners]) listener();
}

function subscribePending(listener: () => void): () => void {
  pendingListeners.add(listener);
  return () => pendingListeners.delete(listener);
}

/** A reader of `sessionId`'s pick arrives; the returned release, when it was the last, retires an answered pick. */
function readPending(sessionId: string): () => void {
  readers.set(sessionId, (readers.get(sessionId) ?? 0) + 1);
  return () => {
    const left = (readers.get(sessionId) ?? 1) - 1;
    if (left > 0) {
      readers.set(sessionId, left);
      return;
    }
    readers.delete(sessionId);
    if (pendingSelections.get(sessionId)?.mark) {
      pendingSelections.delete(sessionId);
      publishPending();
    }
  };
}

/** `authoritative` with the pick still on its way laid over it. A change of fields shows over the stored route of its
 *  model and not at all once the session runs another model; a pick of another model shows its own route. */
function overlay(pending: PendingSelection | null | undefined, authoritative: DesktopModelSelection) {
  if (!pending) return authoritative;
  if (pending.kind === 'fields' && !sameModel(authoritative, pending.selection)) return authoritative;
  return mergeRoutePreference(authoritative, pending.selection);
}

/** The conversation's selection as its pickers show it: `authoritative` with its pending pick laid over it. */
export function shownModelSelection(sessionId: string, authoritative: DesktopModelSelection): DesktopModelSelection {
  return overlay(pendingSelections.get(sessionId), authoritative);
}

/** Previews `next` over the conversation's route as `shown` (its stored route and a pick still on its way): a pick of
 *  another model when it names one, else a change of the fields it sets. A change on the model of the pick still on
 *  its way adds to it; one on another model replaces it. The token names this pick to `settleModelSelection`. */
export function beginModelSelection(sessionId: string, shown: RouteModel, next: DesktopModelSelection): number {
  const token = ++sequence;
  const current = pendingSelections.get(sessionId);
  let entry: Pick<PendingSelection, 'kind' | 'selection'>;
  if (!sameModel(next, shown)) entry = { kind: 'route', selection: next };
  else if (current && sameModel(current.selection, next)) {
    entry = { kind: current.kind, selection: mergeRoutePreference(current.selection, next) };
  } else entry = { kind: 'fields', selection: next };
  pendingSelections.set(sessionId, { token, sessionId, ...entry, mark: null });
  publishPending();
  return token;
}

/** The pick's call answered (`mark`: what the stream must reach), or failed or had no stream to wait for (null). A
 *  pick a newer one replaced settles nothing; one nothing reads any more is retired. */
export function settleModelSelection(sessionId: string, token: number, mark: DesktopStreamPosition | null): void {
  const current = pendingSelections.get(sessionId);
  if (!current || current.token !== token) return;
  if (mark && readers.has(sessionId)) pendingSelections.set(sessionId, { ...current, mark });
  else pendingSelections.delete(sessionId);
  publishPending();
}

export function useModelSelection(
  sessionId: string,
  authoritative: DesktopModelSelection,
  store: SessionLaneStoreApi = defaultSessionLaneStore
) {
  // A control with no session previews its picks for itself alone.
  const ownKey = useId();
  const key = sessionId || ownKey;
  const active = useSyncExternalStore(
    subscribePending,
    () => pendingSelections.get(key) ?? null,
    () => pendingSelections.get(key) ?? null
  );
  useEffect(() => readPending(key), [key]);
  // Heard only while an answered pick waits for its mark.
  const position = useSessionLaneStreamPosition(active?.mark && sessionId ? sessionId : '', store);
  const selection = overlay(active, authoritative);
  // biome-ignore lint/correctness/useExhaustiveDependencies: position is the trigger: a publication that moves it may reach the mark.
  useEffect(() => {
    if (active?.mark && store.streamReached(sessionId, active.mark)) settleModelSelection(key, active.token, null);
  }, [active, position, key, sessionId, store]);
  return {
    selection,
    pending: active !== null && !active.mark,
    begin: (next: DesktopModelSelection) => beginModelSelection(key, selection, next),
    /** The call answered (`mark`: what the stream must reach), or failed or had no stream to wait for (null). */
    settle: (token: number, mark: DesktopStreamPosition | null) => settleModelSelection(key, token, mark),
  };
}

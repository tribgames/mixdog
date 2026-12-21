import { useEffect, useLayoutEffect, useState, useSyncExternalStore } from 'react';
import { isRemoteHostRenderer } from './remote-ui-projection';
import { defaultSessionLaneStore } from './session-lane-store';
import { reportSessionEntry } from './session-read-diagnostics';
import { useWorkspaceCovered } from './workspace-cover';

/** Until startup settles, an empty set is the boot's provisional New Task frame, not a view. */
function provisionalBootFrame(sessionIds: readonly string[]): boolean {
  return (
    sessionIds.length === 0 &&
    isRemoteHostRenderer() &&
    !(window as { __mixdogStartupSettled?: boolean }).__mixdogStartupSettled
  );
}

let shownSessionIds: readonly string[] = [];
let shownSessionSet: ReadonlySet<string> = new Set();
const visibleSessionListeners = new Set<(sessionIds: ReadonlySet<string>) => void>();

/** The lane store learns the registration too: a shown session's lane is its
 *  current state once a frame arrives (session-attention-index). */
function setShownSessionIds(sessionIds: readonly string[]): void {
  shownSessionIds = sessionIds;
  shownSessionSet = new Set(sessionIds);
  defaultSessionLaneStore.setShownSessionIds(sessionIds);
  for (const listener of [...visibleSessionListeners]) listener(shownSessionSet);
}

/** The sessions this window currently shows (last registration). */
export function currentVisibleSessionIds(): readonly string[] {
  return shownSessionIds;
}

/** Whether a mounted surface currently owns the window's visible session registration. */
export function hasVisibleSessionRegistration(): boolean {
  return visibleRegistration.active();
}

/** Whether `sessionId` is in the window's current visible session registration. */
export function isVisibleSession(sessionId: string): boolean {
  return shownSessionSet.has(sessionId);
}

/** Hears every visible-session registration update with the newly active session set. */
export function subscribeVisibleSessionIds(listener: (sessionIds: ReadonlySet<string>) => void): () => void {
  visibleSessionListeners.add(listener);
  return () => {
    visibleSessionListeners.delete(listener);
  };
}

interface RegistrationHolder<T> {
  value: T;
}

/** One window-wide value held by several hook instances: the newest registration
 *  is the value, and a leaving instance withdraws only its own. */
function createSharedRegistration<T>(none: T, apply: (value: T) => void) {
  // Mounted holders in registration order, the newest last.
  const holders: RegistrationHolder<T>[] = [];
  return {
    none,
    active(): boolean {
      return holders.length > 0;
    },
    hold(holder: RegistrationHolder<T>, value: T): void {
      const index = holders.indexOf(holder);
      if (index >= 0) holders.splice(index, 1);
      holder.value = value;
      holders.push(holder);
      apply(value);
    },
    release(holder: RegistrationHolder<T>): void {
      const index = holders.indexOf(holder);
      if (index < 0) return;
      holders.splice(index, 1);
      if (index === holders.length) apply(holders.at(-1)?.value ?? none);
    },
  };
}

/** `key` is the content signature of `value`. */
function useSharedRegistration<T>(
  registration: ReturnType<typeof createSharedRegistration<T>>,
  value: T,
  key: string
): void {
  const [holder] = useState<RegistrationHolder<T>>(() => ({ value: registration.none }));
  // biome-ignore lint/correctness/useExhaustiveDependencies: key is the content signature of value, so a new value with the same ids does not re-register
  useLayoutEffect(() => {
    registration.hold(holder, value);
  }, [key]);
  useEffect(() => () => registration.release(holder), [registration, holder]);
}

// The registration in flight: a newer one cancels its retries and its wait for startup.
let cancelVisibleRegistration = (): void => undefined;

function registerVisibleSessions(sessionIds: readonly string[]): void {
  cancelVisibleRegistration();
  cancelVisibleRegistration = () => undefined;
  setShownSessionIds(sessionIds);
  const register = window.mixdogDesktop?.setVisibleSessions;
  if (!register) return;
  const ids = [...sessionIds];
  let cancelled = false;
  let timer = 0;
  let attempt = 0;
  const run = async (): Promise<void> => {
    let accepted = false;
    for (const id of ids) reportSessionEntry(id, 'visible-register', { attempt: attempt + 1 });
    try {
      accepted = (await register(ids)) === true;
    } catch {
      /* retry while current */
    }
    if (cancelled || accepted) return;
    const delay = Math.min(1_000, 80 * 2 ** Math.min(attempt++, 4));
    for (const id of ids) reportSessionEntry(id, 'visible-retry', { attempt, retryMs: delay });
    timer = window.setTimeout(() => {
      void run();
    }, delay);
  };
  if (provisionalBootFrame(ids)) {
    // Still empty once startup settles (a New Task boot): register it then.
    const settled = () => void run();
    window.addEventListener('mixdog:startup-settled', settled, { once: true });
    cancelVisibleRegistration = () => {
      cancelled = true;
      window.removeEventListener('mixdog:startup-settled', settled);
      window.clearTimeout(timer);
    };
    return;
  }
  cancelVisibleRegistration = () => {
    cancelled = true;
    window.clearTimeout(timer);
  };
  void run();
}

const visibleRegistration = createSharedRegistration<readonly string[]>([], registerVisibleSessions);

/** The sessions of the panes: painted, or covered by a modal or an expanded sheet. */
interface PaneSessions {
  painted: readonly string[];
  covered: readonly string[];
}

let screenSessionIds: readonly string[] = [];
const screenSessionListeners = new Set<() => void>();

function publishScreenSessions({ painted, covered }: PaneSessions): void {
  screenSessionIds = [...painted];
  for (const listener of screenSessionListeners) listener();
  window.mixdogDesktop?.reportScreenSessions?.([...painted], [...covered]);
}

const screenRegistration = createSharedRegistration<PaneSessions>({ painted: [], covered: [] }, publishScreenSessions);

function subscribeScreenSessions(listener: () => void): () => void {
  screenSessionListeners.add(listener);
  return () => screenSessionListeners.delete(listener);
}

/** The sessions this window paints (last report): every visible pane, the
 *  focused one or not. Unread reading follows it. */
export function currentScreenSessionIds(): readonly string[] {
  return screenSessionIds;
}

/** `currentScreenSessionIds`, re-rendering the caller on every report. */
export function useScreenSessionIds(): readonly string[] {
  return useSyncExternalStore(
    subscribeScreenSessions,
    () => screenSessionIds,
    () => screenSessionIds
  );
}

/** Tell main which sessions this window actually shows (pane-active sessions
 *  only), so a completion elsewhere still notifies while this window is focused. Nothing is shown while a modal or an
 *  expanded sheet covers the workspace; the report follows those transitions and names the covered ones apart. */
export function useScreenSessions(sessionIds: readonly string[]): void {
  const isCovered = useWorkspaceCovered();
  const painted = isCovered ? [] : sessionIds;
  const covered = isCovered ? sessionIds : [];
  useSharedRegistration(screenRegistration, { painted, covered }, `${painted.join('\0')}\x01${covered.join('\0')}`);
}

export function useVisibleSessions(sessionIds: string[]): void {
  useSharedRegistration(visibleRegistration, sessionIds, sessionIds.join('\0'));
}

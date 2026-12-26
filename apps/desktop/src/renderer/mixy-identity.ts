import { useEffect, useSyncExternalStore } from 'react';
import { type AgentAvatarValue, normalizeAgentAvatar } from '../shared/core-src/runtime/shared/agent-avatar.mjs';
import type { DesktopApi } from '../shared/contract';
import { invalidateSidebarReferenceForMutation } from './sidebar-reference-cache';
import { keepSidebarPart } from './stored-sidebar';

export const MIXY_DEFAULT_NAME = 'Mixy';

export interface MixyStatus {
  /** null: not answered yet. A failed read is no answer: it stays null and
   *  is read again (READ_RETRY_MS), never taken as created. */
  created: boolean | null;
  name: string;
  avatar: AgentAvatarValue | null;
}

type StatusApi = Partial<Pick<DesktopApi, 'invokeCapability'>> | undefined;

const UNREAD: MixyStatus = { created: null, name: '', avatar: null };
let status: MixyStatus = UNREAD;
/** `status` is what a phone stored of it: shown, and still to be read. */
let stored = false;
let reading: Promise<void> | null = null;
/** Asked to read again while a read runs: one read follows that one, however many asked. */
let readAgain = false;
let readingApi: StatusApi;
/** Open 대표 에이전트 dialogs (one per Agents pane, mixy-first.tsx): while any
 *  is on screen the starter guide's welcome never shows on top of, or under,
 *  it. */
let openDialogs = 0;
const listeners = new Set<() => void>();
const notify = () => {
  for (const listener of listeners) listener();
};
const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
};

/** Adopt a host answer (getLeadStatus / setLeadCreated / saveLeadIdentity). */
export function publishMixyStatus(value: unknown): void {
  stored = false;
  const next = value && typeof value === 'object' ? (value as Record<string, unknown>) : {};
  const updated: MixyStatus = {
    created: typeof next.created === 'boolean' ? next.created : (status.created ?? next.created !== false),
    name: typeof next.name === 'string' ? next.name.trim() : status.name,
    avatar: 'avatar' in next ? (normalizeAgentAvatar(next.avatar) ?? null) : status.avatar,
  };
  const renamed = updated.name !== status.name || JSON.stringify(updated.avatar) !== JSON.stringify(status.avatar);
  if (!renamed && updated.created === status.created) return;
  status = updated;
  // Contacts, rooms and tab titles are built from the agents catalog: re-read
  // it so they pick up the new name and face.
  if (renamed) invalidateSidebarReferenceForMutation('saveLeadIdentity');
  notify();
}

keepSidebarPart('mixy', {
  read: () => (status.created === null || stored ? undefined : status),
  show(value) {
    if (status.created !== null || typeof (value as Partial<MixyStatus> | null)?.created !== 'boolean') return;
    publishMixyStatus(value);
    stored = true;
  },
  clear() {
    const asked = status.created !== null || reading !== null || retryTimer !== null;
    resetMixyStatus();
    // Its readers ask once, as they mount: the next PC is asked for them.
    if (asked) requestMixyStatus(readingApi);
  },
});

/** Waits before each new read after a failed one (the last one repeats). A
 *  failed read once counted as created for the rest of the run: a profile
 *  without Mixy then showed it (its row, the desktop pet) until a restart. */
const READ_RETRY_MS = Object.freeze([2_000, 5_000, 15_000, 30_000]);
let failedReads = 0;
let retryTimer: ReturnType<typeof setTimeout> | null = null;
/** Bumped by every reset and by a read of another host: a read begun before it no longer
 *  answers, retries or ends the current one. */
let generation = 0;

/** Back to unread. */
export function resetMixyStatus(value: Partial<MixyStatus> | null = null): void {
  status = value ? { ...UNREAD, ...value } : UNREAD;
  stored = false;
  generation += 1;
  reading = null;
  readAgain = false;
  failedReads = 0;
  if (retryTimer) clearTimeout(retryTimer);
  retryTimer = null;
  notify();
}

export function readMixyStatus(api: StatusApi): void {
  if ((status.created === null || stored) && !reading && !retryTimer) requestMixyStatus(api);
}

/** Another client may have made, renamed or removed Mixy: reads the status
 *  again, keeping the last answer on screen. Nothing to do before a first read. */
export function rereadMixyStatus(api: StatusApi): void {
  if (status.created === null && !reading && !retryTimer) return;
  if (retryTimer) clearTimeout(retryTimer);
  retryTimer = null;
  if (reading && readingApi === api) readAgain = true;
  else requestMixyStatus(api);
}

function requestMixyStatus(api: StatusApi): void {
  if (!api?.invokeCapability) return;
  generation += 1;
  const own = generation;
  readAgain = false;
  readingApi = api;
  /** Whether this read's outcome counts: an ask made meanwhile is answered by the read that follows instead. */
  const settled = () => {
    if (own !== generation) return false;
    reading = null;
    if (!readAgain) return true;
    requestMixyStatus(api);
    return false;
  };
  reading = Promise.resolve(api.invokeCapability({ capability: 'getLeadStatus', args: [] })).then(
    (result) => {
      if (!settled()) return;
      failedReads = 0;
      publishMixyStatus(result?.value);
    },
    () => {
      if (!settled()) return;
      const wait = READ_RETRY_MS[Math.min(failedReads, READ_RETRY_MS.length - 1)];
      failedReads += 1;
      const timer = setTimeout(() => {
        if (retryTimer !== timer) return;
        retryTimer = null;
        requestMixyStatus(api);
      }, wait);
      // Never what keeps a process (a test run) alive.
      (timer as { unref?: () => void }).unref?.();
      retryTimer = timer;
    }
  );
}

/** Marks one dialog open; the returned release marks it closed (once). */
export function holdMixyDialogOpen(): () => void {
  openDialogs += 1;
  if (openDialogs === 1) notify();
  let held = true;
  return () => {
    if (!held) return;
    held = false;
    openDialogs -= 1;
    if (openDialogs === 0) notify();
  };
}
export const mixyDialogOpen = (): boolean => openDialogs > 0;

/** The display name: the user's choice, else Mixy. */
export const mixyName = (): string => status.name || MIXY_DEFAULT_NAME;
/** The stored face; null means Mixy's pup (agentAvatar's default for `lead`). */
export const mixyAvatar = (): AgentAvatarValue | null => status.avatar;

export function useMixyStatus(api: StatusApi, enabled = true): MixyStatus {
  const value = useSyncExternalStore(
    subscribe,
    () => status,
    () => status
  );
  useEffect(() => {
    if (enabled) readMixyStatus(api);
  }, [api, enabled]);
  return value;
}

export function useMixyDialogOpen(): boolean {
  return useSyncExternalStore(subscribe, mixyDialogOpen, mixyDialogOpen);
}

/** Window event: show the Agents view (where the representative bot is made). */
export const OPEN_AGENTS_VIEW_EVENT = 'mixdog:open-agents-view';

// The automation picker (a routine view with no bot) asks the Agents pane to
// open the dialog; a pane not mounted yet takes the request on mount.
const requests = new Set<() => void>();
let pendingRequest = false;
export function requestMixyDialog(): void {
  pendingRequest = requests.size === 0;
  for (const listener of requests) listener();
}
export function onMixyDialogRequest(listener: () => void): () => void {
  if (pendingRequest) {
    pendingRequest = false;
    queueMicrotask(listener);
  }
  requests.add(listener);
  return () => {
    requests.delete(listener);
  };
}

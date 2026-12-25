import { useCallback, useSyncExternalStore } from 'react';

import {
  type DesktopVisualizeEvent,
  type VisualizeCommandResult,
  type VisualizeInlineContent,
  type VisualizeSessionState,
  type VisualizeTabView,
  VISUALIZE_PANELS_EVENT,
  visualizeThumbnail,
} from '../shared/visualize';
import { browserPageRequestsAvailable, requestBrowserPage } from './browser-page-request';
import { uiFormatLocale } from './i18n';
import { registerIdleReclaim } from './idle-reclaim';
import { linkOpenTarget } from './link-open-target';
import { isMobileRemoteSurface } from './mobile-surface';
import type { ThumbnailPicture } from './persisted-thumbnail';
import { enforceRendererCacheBudget, registerBudgetedCache } from './renderer-cache-budget';
import { estimateRetainedChars } from './renderer-value-weight';
import { useSurfaceActive } from './surface-activity';
import { timeFormatOptions } from './time-format-preference';
import { livePanes, releaseVisualizeSessionCards, sameTarget, trimVisualizeCardMemory } from './visualize-card-model';
import { pruneVisualizeProposals, releaseVisualizeProposals } from './visualize-feedback-gate';
import { pruneVisualizeInlineBodies } from './visualize-inline-body';
import { dropVisualizeTweakDefs, pruneVisualizeTweaks, releaseVisualizeTweaks } from './visualize-tweaks-store';
import { pruneVisualizePages } from './visualize-page-memory';
import {
  onVisualizeNote,
  tellVisualizeWindows,
  visualizeConversationHere,
  visualizeStandsApart,
  visualizeStandsHere,
  visualizeStandsOut,
} from './visualize-windows';
import { emitVisualizeZoomInput } from './visualize-zoom';

type Listener = () => void;
type RevealListener = (sessionId: string) => void;

const EMPTY: VisualizeSessionState = Object.freeze({ sessionId: '', tabs: [], active: null });
const EMPTY_VERSIONS: ReadonlyMap<string, number> = new Map();

interface EvictedSessionEntry {
  active: string | null;
  openedAt: number;
  versions: ReadonlyMap<string, number>;
  placeholder: VisualizeSessionState;
  goneOnly?: true;
  failed: boolean;
  retries: number;
}

const RECENT_READER_LRU_MAX = 4;
export const GONE_ONLY_STATE_LRU_MAX = 32;
const REHYDRATE_RETRY_DELAY_MS = 1_500;
const REHYDRATE_MAX_RETRIES = 2;

/** What each session shows. While an agent turn runs that is the result of
 *  the last turn that ended: main keeps the running turn's work until its end. */
let states = new Map<string, VisualizeSessionState>();
/** Active hook readers per session (visible surfaces only); pinned along with `onScreen`. */
const sessionReaders = new Map<string, number>();
/** Bounded LRU of sessions recently read by a visible `useVisualizeState` hook;
 *  retained across transient `<Activity mode="hidden">` unmounts to prevent eviction flicker. */
const recentReaderSessions = new Set<string>();
/** Sessions dropped from `states` or `goneOnlyStates` while off screen (budget, idle reclaim, or LRU cap). */
const evictedSessions = new Map<string, EvictedSessionEntry>();
/** Zero-tab sessions kept only for their turn-end `goneOpens` records, without tabs, history, or panel availability. */
let goneOnlyStates = new Map<string, VisualizeSessionState>();
/** Sessions with missed updates from a reconnect resync, pinned until their deferred reveal runs. */
const pendingResyncPins = new Map<string, number>();
const resyncTimers = new Set<ReturnType<typeof setTimeout>>();
const stateWeights = new WeakMap<VisualizeSessionState, number>();
let retainedStateChars = 0;
let retainedGoneOnlyChars = 0;
let rehydrateInFlight: Promise<void> | null = null;
let rehydrateRetryTimer: ReturnType<typeof setTimeout> | null = null;
/** The sessions with a turn whose work main keeps back (`held` events and
 *  snapshots), each with when the oldest turn not shown yet started (ms; 0
 *  when the host did not say). */
const heldSince = new Map<string, number>();
/** Tool call ids held by the running turn(s) of each held session. */
const heldCalls = new Map<string, ReadonlySet<string>>();

function setHeldCallsFor(sessionId: string, calls: readonly string[] | undefined): void {
  const clean = Array.isArray(calls) ? calls.filter((id) => typeof id === 'string' && id.length > 0) : [];
  if (clean.length === 0) {
    heldCalls.delete(sessionId);
    return;
  }
  const current = heldCalls.get(sessionId);
  if (current && current.size === clean.length && clean.every((id) => current.has(id))) return;
  heldCalls.set(sessionId, new Set(clean));
}

function clearHold(sessionId: string): void {
  heldSince.delete(sessionId);
  heldCalls.delete(sessionId);
}
const listeners = new Set<Listener>();
const revealListeners = new Set<RevealListener>();
const emptiedListeners = new Set<RevealListener>();
/** Whether the user has another view open where the session's panel would come forward; the app shell answers. */
let otherPanelViewOpen: (sessionId: string) => boolean = () => false;
/** Reveals asked for before the app shell subscribed (a reloaded renderer
 *  hydrates before its effects run); delivered to the first listener. */
const pendingReveals = new Set<string>();
/** Per session: the file a chat card asked to show that is gone, and the tab
 *  that was active then. The panel's body says so until another tab is shown
 *  or picked. This device's only: the host never had a tab for it. */
const missingOpens = new Map<string, { target: string; active: string | null }>();
let connected = false;
let disconnectHost: (() => void) | null = null;
let startupHydrateRequest: Promise<unknown> | null = null;
let startupHydrateFailed = false;
let startupHydrateSettled = false;
/** Sessions whose state came with the panel from another window: the first snapshot is newer. */
const seededSessions = new Set<string>();
/** Sessions touched by live events or release while the initial `connect()` snapshot is in flight. */
let bootTouchedSessions: Set<string> | null = null;

function hostSupportsStartupHydrate(): boolean {
  if (typeof window === 'undefined') return false;
  const api = window.mixdogDesktop;
  return typeof api?.onVisualizeChanged === 'function' && typeof api?.visualizeState === 'function';
}

const PANEL_MEMORY_KEY = 'mixdog.visualize.panels.v1';

/** Sessions whose visualize panel is on screen right now (VisualizePane). */
const onScreen = new Set<string>();
/** The tab the user picked in a session's panel (strip, chat card). */
const userPicks = new Map<string, string>();
/** The tab the agent showed last in a session whose phone panel was closed (keptLocalActive): the panel opens and stays on it,
 *  whatever the host has selected, until the user picks another or the agent shows one. */
const hostPicks = new Map<string, string>();
/** A user's request to open a closed tab or history entry, per session: the
 *  reveal of a tab that is exactly its target (within USER_OPEN_TTL_MS)
 *  shows the panel, on the phone too, once. */
interface UserOpen {
  matches: (tab: VisualizeTabView) => boolean;
  expires: number;
  /** A turn preview opened behind the agent's own opens: made or updated,
   *  never shown over them. */
  silent?: boolean;
}
const userOpens = new Map<string, UserOpen>();
const USER_OPEN_TTL_MS = 15_000;
/** A turn's end opening its previews (openTurnPreviews), one entry per open
 *  request: when main's open of exactly that tab arrives, a panel the user
 *  keeps closed at that moment stays closed (the tab is only made or updated). */
const previewOpens = new Map<string, UserOpen[]>();
/** Tabs with a change the user has not had on screen, per session. */
let updatedTabs = new Map<string, ReadonlySet<string>>();
const NO_UPDATES: ReadonlySet<string> = new Set();
interface PanelMemory {
  open: Set<string>;
  closed: Set<string>;
}
let panelMemoryCache: PanelMemory | null = null;

function panelMemory(): PanelMemory {
  if (panelMemoryCache) return panelMemoryCache;
  let open: string[] = [];
  let closed: string[] = [];
  try {
    const parsed = JSON.parse(globalThis.localStorage?.getItem(PANEL_MEMORY_KEY) ?? '{}');
    if (Array.isArray(parsed?.open)) open = parsed.open.map(String);
    if (Array.isArray(parsed?.closed)) closed = parsed.closed.map(String);
  } catch {
    // Unreadable memory starts empty.
  }
  panelMemoryCache = { open: new Set(open), closed: new Set(closed) };
  return panelMemoryCache;
}

function savePanelMemory(): void {
  // A panel in a window of its own is not one the main window brings back.
  if (visualizeStandsOut()) return;
  const memory = panelMemory();
  try {
    globalThis.localStorage?.setItem(
      PANEL_MEMORY_KEY,
      JSON.stringify({ open: [...memory.open], closed: [...memory.closed] })
    );
  } catch {
    // Best-effort: the in-memory sets still apply for this renderer.
  }
}

const VISUALIZE_STATE_MEASURE_LIMIT = 64 * 1024 * 1024;

function stateChars(state: VisualizeSessionState): number {
  let chars = stateWeights.get(state);
  if (chars === undefined) {
    chars = estimateRetainedChars(state, VISUALIZE_STATE_MEASURE_LIMIT);
    stateWeights.set(state, chars);
  }
  return chars;
}

function evictedPlaceholderFor(state: VisualizeSessionState): VisualizeSessionState {
  return Object.freeze({
    sessionId: state.sessionId,
    tabs: [],
    active: null,
    ...(state.goneOpens?.length ? { goneOpens: state.goneOpens } : {}),
  });
}

function touchRecentReader(sessionId: string): void {
  const evicted = evictedSessions.get(sessionId);
  if (!sessionId || (!states.has(sessionId) && (!evicted || evicted.goneOnly))) return;
  recentReaderSessions.delete(sessionId);
  recentReaderSessions.add(sessionId);
  while (recentReaderSessions.size > RECENT_READER_LRU_MAX) {
    const oldest = recentReaderSessions.values().next().value;
    if (oldest === undefined) break;
    recentReaderSessions.delete(oldest);
  }
}

function clearRehydrateRetryTimer(): void {
  if (rehydrateRetryTimer !== null) {
    clearTimeout(rehydrateRetryTimer);
    rehydrateRetryTimer = null;
  }
}

function clearResyncTimers(): void {
  for (const timer of resyncTimers) clearTimeout(timer);
  resyncTimers.clear();
}

/** Takes one from `key`'s count, dropping it at zero; whether any remain. */
function countDown(counts: Map<string, number>, key: string): boolean {
  const remaining = (counts.get(key) ?? 0) - 1;
  if (remaining > 0) counts.set(key, remaining);
  else counts.delete(key);
  return remaining > 0;
}

function notifyEmptied(sessionId: string): void {
  for (const listener of emptiedListeners) listener(sessionId);
}

function pruneSessionPaneState(sessionId: string, state: VisualizeSessionState | undefined): void {
  const tabs = state?.tabs ?? [];
  pruneVisualizeInlineBodies(sessionId, tabs);
  pruneVisualizeTweaks(sessionId, tabs);
  pruneVisualizeProposals(sessionId, tabs);
  pruneVisualizePages(sessionId, tabs);
}

function isActiveSession(sessionId: string): boolean {
  return onScreen.has(sessionId) || (sessionReaders.get(sessionId) ?? 0) > 0;
}

function isPinnedSession(sessionId: string): boolean {
  return (
    isActiveSession(sessionId) || recentReaderSessions.has(sessionId) || (pendingResyncPins.get(sessionId) ?? 0) > 0
  );
}

function makeEvictedGoneOnlyEntry(): EvictedSessionEntry {
  return {
    active: null,
    openedAt: 0,
    versions: EMPTY_VERSIONS,
    placeholder: EMPTY,
    goneOnly: true,
    failed: false,
    retries: 0,
  };
}

function hasAvailableVisuals(): boolean {
  if (states.size > 0) return true;
  for (const entry of evictedSessions.values()) {
    if (!entry.goneOnly) return true;
  }
  return false;
}

function goneOnlyRecord(state: VisualizeSessionState): VisualizeSessionState {
  return {
    sessionId: state.sessionId,
    tabs: [],
    active: null,
    goneOpens: state.goneOpens,
  };
}

function setGoneOnlyEntry(sessionId: string, state: VisualizeSessionState): void {
  const prev = goneOnlyStates.get(sessionId);
  if (prev) {
    retainedGoneOnlyChars -= stateChars(prev);
    goneOnlyStates.delete(sessionId);
  }
  goneOnlyStates.set(sessionId, state);
  retainedGoneOnlyChars += stateChars(state);
}

function deleteGoneOnlyEntry(sessionId: string): boolean {
  const prev = goneOnlyStates.get(sessionId);
  if (!prev) return false;
  goneOnlyStates.delete(sessionId);
  retainedGoneOnlyChars -= stateChars(prev);
  return true;
}

function setGoneOnlyMap(next: Map<string, VisualizeSessionState>): void {
  goneOnlyStates = next;
  let total = 0;
  for (const state of goneOnlyStates.values()) total += stateChars(state);
  retainedGoneOnlyChars = total;
}

function touchGoneOnlyState(sessionId: string): void {
  const current = goneOnlyStates.get(sessionId);
  if (!current) return;
  goneOnlyStates.delete(sessionId);
  goneOnlyStates.set(sessionId, current);
}

function trimGoneOnlyMap(map: Map<string, VisualizeSessionState>, maxEntries: number): string[] {
  if (map.size <= maxEntries) return [];
  const evicted: string[] = [];
  for (const sessionId of [...map.keys()]) {
    if (map.size <= maxEntries) break;
    if (isActiveSession(sessionId)) continue;
    map.delete(sessionId);
    evicted.push(sessionId);
  }
  return evicted;
}

function trimGoneOnlyStates(maxEntries: number): boolean {
  if (goneOnlyStates.size <= maxEntries) return false;
  let evicted = false;
  for (const sessionId of [...goneOnlyStates.keys()]) {
    if (goneOnlyStates.size <= maxEntries) break;
    if (isActiveSession(sessionId)) continue;
    deleteGoneOnlyEntry(sessionId);
    evictedSessions.set(sessionId, makeEvictedGoneOnlyEntry());
    evicted = true;
  }
  return evicted;
}

function syncGoneOnlyState(state: VisualizeSessionState): boolean {
  if (state.tabs.length || !state.goneOpens?.length) {
    return deleteGoneOnlyEntry(state.sessionId);
  }
  const prev = goneOnlyStates.get(state.sessionId);
  const shared = shareSession(prev, goneOnlyRecord(state));
  if (shared === prev) {
    touchGoneOnlyState(state.sessionId);
    return false;
  }
  setGoneOnlyEntry(state.sessionId, shared);
  trimGoneOnlyStates(GONE_ONLY_STATE_LRU_MAX);
  return true;
}

function setStatesMap(next: Map<string, VisualizeSessionState>): void {
  states = next;
  // Another tab came forward (or the session left): the gone file's line is over.
  for (const [sessionId, missing] of missingOpens) {
    if ((next.get(sessionId)?.active ?? null) !== missing.active) missingOpens.delete(sessionId);
  }
  let total = 0;
  for (const [id, state] of states) {
    evictedSessions.delete(id);
    deleteGoneOnlyEntry(id);
    total += stateChars(state);
  }
  retainedStateChars = total;
}

function touchState(sessionId: string): void {
  const current = states.get(sessionId);
  if (!current) return;
  states.delete(sessionId);
  states.set(sessionId, current);
}

function pinnedStateChars(): number {
  let total = 0;
  for (const [id, state] of states) {
    if (isPinnedSession(id)) total += stateChars(state);
  }
  for (const [id, state] of goneOnlyStates) {
    if (isActiveSession(id)) total += stateChars(state);
  }
  return total;
}

function evictUnpinnedStates(targetChars: number): void {
  const totalChars = () => retainedStateChars + retainedGoneOnlyChars;
  if (totalChars() <= targetChars) return;
  let next: Map<string, VisualizeSessionState> | null = null;
  for (const [sessionId, state] of states) {
    if (totalChars() <= targetChars) break;
    if (isPinnedSession(sessionId)) continue;
    next ??= new Map(states);
    next.delete(sessionId);
    evictedSessions.set(sessionId, {
      active: state.active,
      openedAt: lastOpenedAt(state),
      versions: tabVersions(state),
      placeholder: evictedPlaceholderFor(state),
      failed: false,
      retries: 0,
    });
    retainedStateChars -= stateChars(state);
  }
  let evictedGone = false;
  if (totalChars() > targetChars) {
    for (const sessionId of [...goneOnlyStates.keys()]) {
      if (totalChars() <= targetChars) break;
      if (isActiveSession(sessionId)) continue;
      deleteGoneOnlyEntry(sessionId);
      evictedSessions.set(sessionId, makeEvictedGoneOnlyEntry());
      evictedGone = true;
    }
  }
  if (!next && !evictedGone) return;
  if (next) states = next;
  emit();
}

function unrefTimer(timer: ReturnType<typeof setTimeout>): void {
  if (typeof timer === 'object' && 'unref' in timer) {
    (timer as { unref?: () => void }).unref?.();
  }
}

function clearRehydrateRetryIfIdle(): void {
  if (![...evictedSessions.values()].some((entry) => entry.failed && entry.retries <= REHYDRATE_MAX_RETRIES)) {
    clearRehydrateRetryTimer();
  }
}

function rehydrateIfActiveEvicted(): void {
  if ([...evictedSessions.entries()].some(([id, entry]) => isActiveSession(id) && !entry.failed)) {
    rehydrateEvicted();
  }
}

function scheduleRehydrateRetry(): void {
  if (rehydrateRetryTimer !== null) return;
  rehydrateRetryTimer = setTimeout(() => {
    rehydrateRetryTimer = null;
    let cleared = false;
    let retryActive = false;
    for (const [sessionId, entry] of evictedSessions) {
      if (entry.failed && entry.retries <= REHYDRATE_MAX_RETRIES) {
        entry.failed = false;
        cleared = true;
        if (isActiveSession(sessionId)) retryActive = true;
      }
    }
    if (cleared) emit();
    if (retryActive) rehydrateEvicted();
  }, REHYDRATE_RETRY_DELAY_MS);
  unrefTimer(rehydrateRetryTimer);
}

function failRehydrate(targets: ReadonlyArray<readonly [string, EvictedSessionEntry]>): void {
  let shouldRetry = false;
  let updated = false;
  for (const [sessionId, entry] of targets) {
    if (evictedSessions.get(sessionId) !== entry) continue;
    entry.retries += 1;
    entry.failed = true;
    updated = true;
    if (entry.retries <= REHYDRATE_MAX_RETRIES) {
      shouldRetry = true;
    }
  }
  if (updated) emit();
  if (shouldRetry) scheduleRehydrateRetry();
  rehydrateIfActiveEvicted();
}

function applyHeldFromRaw(sessionId: string, raw: VisualizeSessionState): VisualizeSessionState {
  const { held, heldSince: since, heldCalls: calls, ...state } = raw;
  // Also of a session that shows nothing yet: its running turn's cards wait all the same.
  if (held === true) {
    heldSince.set(sessionId, Number.isFinite(since) ? Number(since) : 0);
    setHeldCallsFor(sessionId, calls);
  } else {
    clearHold(sessionId);
  }
  return state;
}

function applyRehydratedSnapshot(
  targets: ReadonlyArray<readonly [string, EvictedSessionEntry]>,
  snapshot: readonly VisualizeSessionState[]
): void {
  const byId = new Map<string, VisualizeSessionState>();
  for (const raw of snapshot) {
    if (raw?.sessionId) byId.set(raw.sessionId, raw);
  }
  const beforeHolds = holdKey();
  const next = new Map(states);
  let statesChanged = false;
  let goneChanged = false;
  let clearedEvicted = false;
  const emptied: string[] = [];
  for (const [sessionId, entry] of targets) {
    if (evictedSessions.get(sessionId) !== entry || entry.failed) continue;
    const raw = byId.get(sessionId);
    if (entry.goneOnly) {
      if (!raw?.goneOpens?.length) {
        evictedSessions.delete(sessionId);
        clearedEvicted = true;
        goneChanged = deleteGoneOnlyEntry(sessionId) || goneChanged;
        if (raw && !raw.tabs.length) applyHeldFromRaw(sessionId, raw);
        else if (!raw) clearHold(sessionId);
        continue;
      }
      if (!isActiveSession(sessionId)) continue;
      evictedSessions.delete(sessionId);
      clearedEvicted = true;
      const state = raw.tabs.length ? raw : applyHeldFromRaw(sessionId, raw);
      goneChanged =
        syncGoneOnlyState({
          sessionId,
          tabs: [],
          active: null,
          goneOpens: state.goneOpens,
        }) || goneChanged;
      continue;
    }
    if (!raw?.tabs.length) {
      evictedSessions.delete(sessionId);
      clearedEvicted = true;
      pruneSessionPaneState(sessionId, undefined);
      if (entry.versions.size > 0) emptied.push(sessionId);
      recentReaderSessions.delete(sessionId);
      if (raw) {
        goneChanged = syncGoneOnlyState(applyHeldFromRaw(sessionId, raw)) || goneChanged;
      } else {
        goneChanged = deleteGoneOnlyEntry(sessionId) || goneChanged;
        clearHold(sessionId);
      }
      continue;
    }
    pruneSessionPaneState(sessionId, raw);
    if (!isActiveSession(sessionId)) continue;
    evictedSessions.delete(sessionId);
    const state = keptLocalActive(applyHeldFromRaw(sessionId, raw), undefined, entry);
    statesChanged = putState(next, state) || statesChanged;
    clearedEvicted = true;
  }
  const holdsChanged = holdKey() !== beforeHolds;
  if (statesChanged) {
    setStatesMap(next);
    emit();
  } else if (goneChanged || holdsChanged || clearedEvicted) {
    emit();
  }
  for (const sessionId of emptied) notifyEmptied(sessionId);
  if (statesChanged || goneChanged) enforceRendererCacheBudget();
  clearRehydrateRetryIfIdle();
  rehydrateIfActiveEvicted();
}

function rehydrateEvicted(): void {
  if (rehydrateInFlight || !evictedSessions.size) return;
  const targets: Array<readonly [string, EvictedSessionEntry]> = [];
  for (const [sessionId, entry] of evictedSessions) {
    if (isActiveSession(sessionId) && !entry.failed) targets.push([sessionId, entry]);
  }
  if (!targets.length) return;
  const api = typeof window === 'undefined' ? undefined : window.mixdogDesktop;
  if (!api?.visualizeState) {
    const emptied: string[] = [];
    for (const [sessionId, entry] of targets) {
      if (evictedSessions.get(sessionId) !== entry) continue;
      evictedSessions.delete(sessionId);
      recentReaderSessions.delete(sessionId);
      if (!entry.goneOnly) pruneSessionPaneState(sessionId, undefined);
      if (entry.versions.size > 0) emptied.push(sessionId);
    }
    if (!evictedSessions.size) clearRehydrateRetryTimer();
    emit();
    for (const sessionId of emptied) notifyEmptied(sessionId);
    return;
  }
  const read = api.visualizeState;
  const request = Promise.resolve()
    .then(() => read())
    .then((snapshot) => {
      if (rehydrateInFlight !== request) return;
      rehydrateInFlight = null;
      if (!snapshot) {
        failRehydrate(targets);
        return;
      }
      applyRehydratedSnapshot(targets, snapshot);
    })
    .catch(() => {
      if (rehydrateInFlight !== request) return;
      rehydrateInFlight = null;
      failRehydrate(targets);
    });
  rehydrateInFlight = request;
}

registerBudgetedCache({
  name: 'visualize-states',
  chars: () => retainedStateChars + retainedGoneOnlyChars,
  pinned: pinnedStateChars,
  trim: evictUnpinnedStates,
});
registerIdleReclaim(() => {
  evictUnpinnedStates(0);
  // What cards and pages of conversations nobody shows said is noted again as they are drawn or loaded.
  trimVisualizeCardMemory(isPinnedSession);
  dropVisualizeTweakDefs((sessionId) => !isPinnedSession(sessionId));
});

/** Test seam: forget the in-memory panel memory so storage is re-read. */
export function resetVisualizePanelMemory(): void {
  disconnectHost?.();
  resetStartupHydrate(false);
  panelMemoryCache = null;
  onScreen.clear();
  recentReaderSessions.clear();
  evictedSessions.clear();
  pendingResyncPins.clear();
  clearResyncTimers();
  rehydrateInFlight = null;
  clearRehydrateRetryTimer();
  userPicks.clear();
  hostPicks.clear();
  userOpens.clear();
  previewOpens.clear();
  missingOpens.clear();
  updatedTabs = new Map();
  heldSince.clear();
  heldCalls.clear();
}

function endBootTouch(): void {
  bootTouchedSessions?.clear();
  bootTouchedSessions = null;
}

function resetStartupHydrate(settled: boolean): void {
  startupHydrateRequest = null;
  startupHydrateFailed = false;
  startupHydrateSettled = settled;
  if (!settled) seededSessions.clear();
  endBootTouch();
}

function emit(): void {
  for (const listener of listeners) listener();
}

/** A session was deleted: everything the visualize panel holds for it goes. */
export function releaseVisualizeSession(sessionId: string): void {
  pruneVisualizeInlineBodies(sessionId, []);
  bootTouchedSessions?.add(sessionId);
  setVisualizePanelOnScreen(sessionId, false);
  recentReaderSessions.delete(sessionId);
  pendingResyncPins.delete(sessionId);
  const hadEvicted = evictedSessions.delete(sessionId);
  const hadGoneOnly = deleteGoneOnlyEntry(sessionId);
  if (!evictedSessions.size) clearRehydrateRetryTimer();
  userPicks.delete(sessionId);
  hostPicks.delete(sessionId);
  userOpens.delete(sessionId);
  previewOpens.delete(sessionId);
  missingOpens.delete(sessionId);
  clearHold(sessionId);
  pendingReveals.delete(sessionId);
  if (updatedTabs.has(sessionId)) {
    updatedTabs = new Map(updatedTabs);
    updatedTabs.delete(sessionId);
  }
  const memory = panelMemory();
  if (memory.open.delete(sessionId) || memory.closed.delete(sessionId)) savePanelMemory();
  if (states.has(sessionId)) {
    const next = new Map(states);
    next.delete(sessionId);
    replaceStates(next);
  } else if (hadEvicted || hadGoneOnly) {
    emit();
  }
  releaseVisualizeTweaks(sessionId);
  releaseVisualizeProposals(sessionId);
  pruneVisualizePages(sessionId, []);
  releaseVisualizeSessionCards(sessionId);
}

function requestReveal(sessionId: string): void {
  if (!revealListeners.size) {
    pendingReveals.add(sessionId);
    return;
  }
  for (const listener of revealListeners) listener(sessionId);
}

/** `next` with every part equal to the same part of `prev` replaced by
 *  `prev`'s own object, so unchanged data keeps its identity (and `prev`
 *  itself comes back when nothing differs). Plain JSON data only. */
function shareStructure<T>(prev: unknown, next: T): T {
  if (prev === next || !prev || !next || typeof prev !== 'object' || typeof next !== 'object') return next;
  if (Array.isArray(next)) {
    if (!Array.isArray(prev)) return next;
    const items = next.map((item, index) => shareStructure(prev[index], item));
    return (items.length === prev.length && items.every((item, index) => item === prev[index]) ? prev : items) as T;
  }
  if (Array.isArray(prev)) return next;
  const before = prev as Record<string, unknown>;
  const keys = Object.keys(next);
  const shared: Record<string, unknown> = {};
  for (const key of keys) shared[key] = shareStructure(before[key], (next as Record<string, unknown>)[key]);
  const same =
    keys.length === Object.keys(before).length && keys.every((key) => key in before && shared[key] === before[key]);
  return (same ? prev : shared) as T;
}

/** `state` sharing everything unchanged with `prev`; tabs are matched by id,
 *  so a reorder or an insert keeps the other tabs' objects. */
function shareSession(prev: VisualizeSessionState | undefined, state: VisualizeSessionState): VisualizeSessionState {
  if (!prev) return state;
  const prevTabs = new Map(prev.tabs.map((tab) => [tab.id, tab]));
  const tabs = state.tabs.map((tab) => shareStructure(prevTabs.get(tab.id), tab));
  const sameTabs = tabs.length === prev.tabs.length && tabs.every((tab, index) => tab === prev.tabs[index]);
  const shared: Record<string, unknown> = { tabs: sameTabs ? prev.tabs : tabs };
  const before = prev as unknown as Record<string, unknown>;
  const keys = Object.keys(state).filter((key) => key !== 'tabs');
  for (const key of keys) shared[key] = shareStructure(before[key], (state as unknown as Record<string, unknown>)[key]);
  const same =
    sameTabs &&
    keys.length === Object.keys(before).filter((key) => key !== 'tabs').length &&
    keys.every((key) => key in before && shared[key] === before[key]);
  return (same ? prev : shared) as unknown as VisualizeSessionState;
}

/** Put `state` into `map`; false when it changes nothing. A session with no
 *  open tabs is dropped so closed visuals never linger in the panel, while any
 *  `goneOpens` record stays available for transcript cards. */
function putState(map: Map<string, VisualizeSessionState>, state: VisualizeSessionState): boolean {
  bootTouchedSessions?.add(state.sessionId);
  const prev = map.get(state.sessionId);
  if (!state.tabs.length) {
    const removedEvicted = evictedSessions.delete(state.sessionId);
    if (removedEvicted) clearRehydrateRetryIfIdle();
    const removedState = map.delete(state.sessionId);
    if (removedState || removedEvicted) recentReaderSessions.delete(state.sessionId);
    const changedGoneOnly = syncGoneOnlyState(state);
    return removedState || removedEvicted || changedGoneOnly;
  }
  deleteGoneOnlyEntry(state.sessionId);
  const shared = shareSession(prev, state);
  if (shared === prev) return false;
  map.delete(state.sessionId);
  map.set(state.sessionId, shared);
  return true;
}

function setState(state: VisualizeSessionState): void {
  const evictedEntry = evictedSessions.get(state.sessionId);
  const evictedHadTabs = (evictedEntry?.versions.size ?? 0) > 0;
  const next = new Map(states);
  if (!putState(next, state)) return;
  replaceStates(next, evictedEntry && !evictedEntry.goneOnly ? [state.sessionId] : undefined);
  if (evictedHadTabs && !next.get(state.sessionId)?.tabs.length) notifyEmptied(state.sessionId);
  enforceRendererCacheBudget();
}

/** `next` becomes the state; a session whose last tab went away is told to
 *  the shell (its 'visualize' panel view has nothing left to show). */
function replaceStates(next: Map<string, VisualizeSessionState>, alsoPrune?: Iterable<string>): void {
  const before = states;
  setStatesMap(next);
  for (const sessionId of [...recentReaderSessions]) {
    const evicted = evictedSessions.get(sessionId);
    if (!next.has(sessionId) && (!evicted || evicted.goneOnly)) recentReaderSessions.delete(sessionId);
  }
  const pruned = new Set<string>();
  const pruneOnce = (sessionId: string, state: VisualizeSessionState | undefined) => {
    if (pruned.has(sessionId)) return;
    pruneSessionPaneState(sessionId, state);
    pruned.add(sessionId);
  };
  for (const [sessionId, state] of before) {
    const now = next.get(sessionId);
    if (now !== state) pruneOnce(sessionId, now);
  }
  for (const [sessionId, now] of next) {
    if (!before.has(sessionId)) pruneOnce(sessionId, now);
  }
  if (alsoPrune) {
    for (const sessionId of alsoPrune) pruneOnce(sessionId, next.get(sessionId));
  }
  emit();
  settleUpdatedTabs();
  for (const [sessionId, state] of before) {
    if (state.tabs.length && !next.get(sessionId)?.tabs.length) {
      notifyEmptied(sessionId);
    }
  }
}

/** The shell clears a session's 'visualize' panel view through this once
 *  its last tab closed (the user's ×, the agent's close, eviction), wherever
 *  that panel is: one off screen would otherwise come back as an empty frame. */
export function onVisualizeEmptied(listener: RevealListener): () => void {
  connect();
  emptiedListeners.add(listener);
  return () => {
    emptiedListeners.delete(listener);
  };
}

// The app window's CSP frame-src may not frame another origin, so the page script hands the address over.
export function openVisualizePageLink(sessionId: string, url: string, external = false): void {
  if (typeof navigator === 'undefined' || !navigator.userActivation?.isActive) return;
  const apart = visualizeStandsApart();
  if (linkOpenTarget({ sessionId, paneAvailable: apart || browserPageRequestsAvailable(), external }) === 'pane') {
    if (apart) tellVisualizeWindows({ type: 'link', sessionId, url });
    else requestBrowserPage(sessionId, url, { newTab: true });
    return;
  }
  void window.mixdogDesktop?.openExternal?.(url)?.catch(() => {});
}

function hasTab(state: Pick<VisualizeSessionState, 'tabs'>, tabId: string | null | undefined): tabId is string {
  return state.tabs.some((tab) => tab.id === tabId);
}

function withActive(state: VisualizeSessionState, active: string | null): VisualizeSessionState {
  return state.active === active ? state : { ...state, active };
}

/** `tabId` of `state`, as now applied, changed: it wears the dot unless the user has it on screen. The phone's closed panel leaves its selected
 *  tab unmarked. */
function markUpdatedTab(state: VisualizeSessionState, tabId: string | null | undefined): void {
  const { sessionId } = state;
  if (!hasTab(state, tabId) || !visualizeStandsHere(sessionId, tabId)) return;
  const seen = state.active === tabId && (onScreen.has(sessionId) || isMobileRemoteSurface());
  setUpdated(sessionId, tabId, !seen);
}

/** Drops the dots of tabs that are gone or that came forward in a panel on screen. */
function settleUpdatedTabs(): void {
  for (const [sessionId, marked] of updatedTabs) {
    const state = states.get(sessionId);
    if (!state) continue;
    for (const tabId of marked) {
      const viewed = state.active === tabId && onScreen.has(sessionId);
      if (viewed || !hasTab(state, tabId)) setUpdated(sessionId, tabId, false);
    }
  }
}

/** Apply one main-process event (exported for tests). */
export function applyVisualizeEvent(event: DesktopVisualizeEvent): void {
  // A zoom gesture from inside a pane frame names no session.
  if (event?.zoom) {
    emitVisualizeZoomInput(event.zoom, event.point);
    return;
  }
  const sessionId = String(event?.sessionId || '');
  if (!sessionId) return;
  if (event.openUrl) {
    requestBrowserPage(sessionId, event.openUrl, {
      newTab: true,
      agent: true,
      ...(event.openRequestId ? { requestId: event.openRequestId } : {}),
    });
  }
  const state = event.state ? { ...event.state, sessionId } : undefined;
  if (event.held && !state) return;
  // `state` is what the session shows, held or not. A change of the hold is
  // announced after that state is applied (below), so no reader sees a turn's
  // end with the state from before it.
  const before = heldSince.get(sessionId);
  const held = Boolean(state && event.held);
  const released = Boolean(state && !event.held && before !== undefined);
  const since = Number.isFinite(event.heldSince) ? Number(event.heldSince) : (before ?? 0);
  if (held) {
    heldSince.set(sessionId, since);
    setHeldCallsFor(sessionId, event.heldCalls);
  }
  if (released) clearHold(sessionId);
  // A tab the user picked holds the panel no longer than the turn it was
  // picked before or during: not against what a new turn opens, and not
  // against a turn's own opens at its end (also the end of a turn whose
  // successor already runs: the hold moves on to that one's start).
  if (released || (held && since !== before)) userPicks.delete(sessionId);
  // An agent open or a content update carries `reveal` (and, from current
  // hosts, the tab it was for): the open policy decides what shows.
  if (event.reveal) showUpdatedTab(sessionId, event.tab || state?.active || '', state);
  else if (state) {
    // A file-change update lands in place: nothing is activated or revealed;
    // a tab that is not on screen wears the dot until it is viewed.
    const shown = keptLocalActive(state);
    setState(shown);
    markUpdatedTab(shown, event.updated);
  }
  if (released || held) emit();
}

/** Whether an open or update of `tabId` brings the panel up on it (the open
 *  policy): no, only while the panel is on screen on another tab the user
 *  picked that still exists. */
export function visualizeUpdateShows(
  state: Pick<VisualizeSessionState, 'tabs'>,
  tabId: string,
  panelOnScreen: boolean,
  pick: string | undefined
): boolean {
  return !(panelOnScreen && pick && pick !== tabId && hasTab(state, pick));
}

function sendActivate(sessionId: string, tabId: string): void {
  void globalThis.window?.mixdogDesktop?.visualizeCommand?.({ sessionId, tabId, action: 'activate' })?.catch(() => {});
}

function setUpdated(sessionId: string, tabId: string, updated: boolean): void {
  const current = updatedTabs.get(sessionId) ?? NO_UPDATES;
  if (current.has(tabId) === updated) return;
  const next = new Set(current);
  if (updated) next.add(tabId);
  else next.delete(tabId);
  updatedTabs = new Map(updatedTabs);
  if (next.size) updatedTabs.set(sessionId, next);
  else updatedTabs.delete(sessionId);
  emit();
}

/** The phone layout with the session's panel off screen: the agent neither
 *  shows it nor moves its selection. */
function phonePanelClosed(sessionId: string): boolean {
  return !onScreen.has(sessionId) && isMobileRemoteSurface();
}

/** When something was last opened in the session (0: the host keeps no list). */
function lastOpenedAt(state: VisualizeSessionState | undefined): number {
  return state?.history?.[0]?.at ?? 0;
}

/** `incoming` keeping this renderer's selected tab while the phone's panel is closed (and that tab still exists), the tab the
 *  agent showed last noted for the panel's opening; otherwise `incoming` as main has it. A change of the host's own selection
 *  is no such tab: another window makes one by itself. `shownTab`: the tab an open or update is for; without it a missed open
 *  is told by the session's list, whose newest open is the last tab. */
function keptLocalActive(
  incoming: VisualizeSessionState,
  shownTab?: string,
  evicted: EvictedSessionEntry | undefined = evictedSessions.get(incoming.sessionId)
): VisualizeSessionState {
  const { sessionId } = incoming;
  const noted = hostPicks.get(sessionId);
  hostPicks.delete(sessionId);
  const known = states.get(sessionId);
  const local = known?.active ?? evicted?.active;
  if (!local || !isMobileRemoteSurface()) return incoming;
  const missed = lastOpenedAt(incoming) > (known ? lastOpenedAt(known) : (evicted?.openedAt ?? 0));
  const opened = shownTab || (missed ? incoming.tabs.at(-1)?.id : noted);
  if (onScreen.has(sessionId)) {
    // An open missed while a known state was on screen is revealed on its own (collectResyncReveals).
    const own = known ? noted : opened;
    if (!hasTab(incoming, own) || userPicks.has(sessionId) || missingOpens.has(sessionId)) return incoming;
    hostPicks.set(sessionId, own);
    return withActive(incoming, own);
  }
  if (hasTab(incoming, opened)) hostPicks.set(sessionId, opened);
  return withActive(incoming, hasTab(incoming, local) ? local : incoming.active);
}

/** The user brings the session's panel up: it opens on the tab the agent showed last while it was closed, not on the one
 *  before it. A tab the user picked, or a gone file the panel names, stays. */
function takeHostPick(sessionId: string): void {
  const tabId = hostPicks.get(sessionId);
  const state = states.get(sessionId);
  if (!tabId || !state || missingOpens.has(sessionId)) return;
  if (userPicks.has(sessionId) || !hasTab(state, tabId)) hostPicks.delete(sessionId);
  else if (state.active !== tabId) setState({ ...state, active: tabId });
}

/** Consumes the session's pending user open when `tab` is exactly its
 *  target and it has not expired. */
function takeUserOpen(sessionId: string, tab: VisualizeTabView | undefined): boolean {
  const pending = userOpens.get(sessionId);
  if (!pending) return false;
  if (pending.expires <= Date.now()) {
    userOpens.delete(sessionId);
    return false;
  }
  if (!tab || !pending.matches(tab)) return false;
  userOpens.delete(sessionId);
  return true;
}

/** Consumes the session's pending preview open of exactly `tab` (expired
 *  ones are dropped); null when there is none. */
function takePreviewOpen(sessionId: string, tab: VisualizeTabView | undefined): UserOpen | null {
  const now = Date.now();
  const pending = (previewOpens.get(sessionId) ?? []).filter((open) => open.expires > now);
  const at = tab ? pending.findIndex((open) => open.matches(tab)) : -1;
  const [taken] = at >= 0 ? pending.splice(at, 1) : [];
  if (pending.length) previewOpens.set(sessionId, pending);
  else previewOpens.delete(sessionId);
  return taken ?? null;
}

/** The user keeps the session's panel closed right now. */
function panelClosedByUser(sessionId: string): boolean {
  return visualizeRevealSuppressed(sessionId) && !onScreen.has(sessionId);
}

/** The app shell answers `otherPanelViewOpen` while it is mounted. */
export function answerOtherPanelViewOpen(answer: (sessionId: string) => boolean): () => void {
  otherPanelViewOpen = answer;
  return () => {
    if (otherPanelViewOpen === answer) otherPanelViewOpen = () => false;
  };
}

/** Applies `base` with the panel on `active`, which the host selects too, and marks the changed `tabId`. */
function applyShownOn(base: VisualizeSessionState, active: string | null, tabId: string | null): void {
  const kept = withActive(base, active);
  setState(kept);
  if (active && kept !== base) sendActivate(base.sessionId, active);
  markUpdatedTab(kept, tabId);
}

function showUpdatedTab(sessionId: string, tabId: string, incoming?: VisualizeSessionState): void {
  const base = incoming ?? states.get(sessionId);
  if (!base) return;
  const opened = base.tabs.find((tab) => tab.id === tabId);
  const user = takeUserOpen(sessionId, opened);
  if (!visualizeStandsHere(sessionId, tabId)) {
    // The window the tab stands in decides what is shown of it.
    takePreviewOpen(sessionId, opened);
    setState(base);
    if (user) {
      tellVisualizeWindows({ type: 'pick', sessionId, tabId });
      requestReveal(sessionId);
    }
    return;
  }
  // A turn preview's open: whether the user keeps the panel closed is asked
  // now, at its reveal, so a close made while it was pending holds.
  const preview = user ? null : takePreviewOpen(sessionId, opened);
  const behind = !user && !phonePanelClosed(sessionId) && otherPanelViewOpen(sessionId);
  if (preview?.silent || behind) {
    // A preview behind the turn's own opens, or any open the user did not ask
    // for while another view is open in the panel's place: the panel stays on
    // what it shows; the tab wears the dot.
    const local = states.get(sessionId)?.active ?? evictedSessions.get(sessionId)?.active;
    applyShownOn(base, hasTab(base, local) ? local : base.active, tabId);
    return;
  }
  if (!user && (phonePanelClosed(sessionId) || (preview && panelClosedByUser(sessionId)))) {
    const kept = incoming ? keptLocalActive(base, tabId) : base;
    setState(kept);
    markUpdatedTab(kept, tabId);
    return;
  }
  const pick = userPicks.get(sessionId);
  if (pick && !visualizeUpdateShows(base, tabId, onScreen.has(sessionId), pick)) {
    applyShownOn(base, pick, tabId);
    return;
  }
  userPicks.delete(sessionId);
  hostPicks.delete(sessionId);
  const shown = hasTab(base, tabId) ? tabId : base.active;
  applyShownOn(base, shown, shown);
  allowVisualizeReveal(sessionId);
  requestReveal(sessionId);
}

/** Tabs with a change the user has not had on screen (the strip and Outputs mark them). */
export function visualizeUpdatedTabs(sessionId: string): ReadonlySet<string> {
  return updatedTabs.get(sessionId) ?? NO_UPDATES;
}

export function useVisualizeUpdatedTabs(sessionId: string): ReadonlySet<string> {
  return useSyncExternalStore(
    subscribe,
    () => visualizeUpdatedTabs(sessionId),
    () => NO_UPDATES
  );
}

/** The session's panel came on screen (true) or left it: while it is off,
 *  the user's tab pick no longer holds back opens and updates. */
export function setVisualizePanelOnScreen(sessionId: string, shown: boolean): void {
  if (!sessionId) return;
  const was = onScreen.has(sessionId);
  let rehydrateReset = false;
  if (shown) {
    takeHostPick(sessionId);
    onScreen.add(sessionId);
    const evicted = touchSession(sessionId);
    if (evicted) {
      if (evicted.failed) {
        evicted.failed = false;
        rehydrateReset = true;
      }
      evicted.retries = 0;
      rehydrateEvicted();
    }
    const viewed = states.get(sessionId)?.active ?? evicted?.active;
    if (viewed) setUpdated(sessionId, viewed, false);
  } else {
    onScreen.delete(sessionId);
    userPicks.delete(sessionId);
  }
  if (was === shown && !rehydrateReset) return;
  // Chat card tiles outline the shown tab only while the panel is on screen.
  emit();
  if (was === shown) return;
  // A paired device tells the desktop (remote-shim-api.ts): an agent open
  // counts as seen on it only while its panel is on screen.
  const view = globalThis.window;
  if (view?.dispatchEvent) view.dispatchEvent(new view.CustomEvent(VISUALIZE_PANELS_EVENT, { detail: [...onScreen] }));
}

/** Whether the session's visualize panel is on screen right now. */
export function visualizePanelOnScreen(sessionId: string): boolean {
  return onScreen.has(sessionId);
}

export function useVisualizePanelOnScreen(sessionId: string): boolean {
  return useSyncExternalStore(
    subscribe,
    () => visualizePanelOnScreen(sessionId),
    () => false
  );
}

/** Marks the session's kept state most recently used; its evicted entry when it keeps none. */
function touchSession(sessionId: string): EvictedSessionEntry | undefined {
  if (states.has(sessionId)) touchState(sessionId);
  else if (goneOnlyStates.has(sessionId)) touchGoneOnlyState(sessionId);
  else return evictedSessions.get(sessionId);
  return undefined;
}

/** The newest version number of each tab (0 without versions). */
function tabVersions(state: VisualizeSessionState | undefined): Map<string, number> {
  return new Map((state?.tabs ?? []).map((tab) => [tab.id, tab.versions?.at(-1)?.n ?? 0]));
}

/** Panels a reload or resume should bring back: open before, not closed by
 *  the user since, and still with tabs. */
function rememberedOpen(state: VisualizeSessionState): boolean {
  const memory = panelMemory();
  return state.tabs.length > 0 && memory.open.has(state.sessionId) && !memory.closed.has(state.sessionId);
}

/** What the holds say, to tell whether a snapshot changed them. */
const holdKey = (): string =>
  JSON.stringify(
    [...heldSince]
      .sort(([a], [b]) => (a < b ? -1 : 1))
      .map(([id, since]) => [id, since, [...(heldCalls.get(id) ?? [])].sort()])
  );

/** A snapshot as an event tells it: each session's state is what it shows,
 *  and `held` says a turn's work is kept back since `heldSince`. */
function takeSnapshot(
  snapshot: readonly VisualizeSessionState[] | null | undefined,
  replace: boolean
): { shown: VisualizeSessionState[]; holdsChanged: boolean } {
  const before = holdKey();
  if (replace) {
    heldSince.clear();
    heldCalls.clear();
  }
  const shown: VisualizeSessionState[] = [];
  for (const raw of snapshot ?? []) {
    if (!raw?.sessionId) continue;
    shown.push(applyHeldFromRaw(raw.sessionId, raw));
  }
  return { shown, holdsChanged: holdKey() !== before };
}

export function hydrateVisualizeStates(snapshot: readonly VisualizeSessionState[] | null | undefined): void {
  const touched = bootTouchedSessions;
  bootTouchedSessions = null;
  resetStartupHydrate(true);
  const reopen: string[] = [];
  const next = new Map(states);
  const { shown, holdsChanged } = takeSnapshot(
    (snapshot ?? []).filter(
      (state) =>
        state?.sessionId &&
        !touched?.has(state.sessionId) &&
        (!states.has(state.sessionId) || seededSessions.has(state.sessionId)) &&
        !evictedSessions.has(state.sessionId) &&
        !goneOnlyStates.has(state.sessionId)
    ),
    false
  );
  let changed = false;
  for (const state of shown) {
    changed = putState(next, state) || changed;
    if (rememberedOpen(state)) reopen.push(state.sessionId);
  }
  for (const sessionId of seededSessions) {
    if (!touched?.has(sessionId) && !shown.some((state) => state.sessionId === sessionId))
      changed = putState(next, { sessionId, tabs: [], active: null }) || changed;
  }
  seededSessions.clear();
  if (changed) setStatesMap(next);
  if (changed || holdsChanged) emit();
  if (changed) enforceRendererCacheBudget();
  if (reopen.length)
    setTimeout(() => reopen.filter((sessionId) => visualizeStandsHere(sessionId)).forEach(requestReveal), 0);
}

/** What the session's panel holds beside its tabs: the user's pick, and the tabs that wear the dot. */
export function visualizePanelHold(sessionId: string): { pick?: string; updated: string[] } {
  const pick = userPicks.get(sessionId);
  return { ...(pick ? { pick } : {}), updated: [...visualizeUpdatedTabs(sessionId)] };
}

export function takeVisualizePanelHold(
  sessionId: string,
  { pick, updated }: { pick?: string; updated: string[] }
): void {
  if (pick) userPicks.set(sessionId, pick);
  for (const tabId of updated) if (hasTab(visualizeStateFor(sessionId), tabId)) setUpdated(sessionId, tabId, true);
}

/** The state the panel had in the window it comes from, shown until main's own is read. */
export function seedVisualizeState(state: VisualizeSessionState): void {
  if (!state.tabs.length || states.has(state.sessionId) || startupHydrateSettled) return;
  seededSessions.add(state.sessionId);
  setStatesMap(new Map(states).set(state.sessionId, state));
  emit();
}

function collectResyncReveals(
  before: ReadonlyMap<string, VisualizeSessionState>,
  beforeEvicted: ReadonlyMap<string, EvictedSessionEntry>,
  next: ReadonlyMap<string, VisualizeSessionState>
): { missed: Array<[string, string]>; reopen: string[] } {
  const missed: Array<[string, string]> = [];
  const reopen: string[] = [];
  for (const [sessionId, state] of next) {
    const known = before.has(sessionId)
      ? tabVersions(before.get(sessionId))
      : (beforeEvicted.get(sessionId)?.versions ?? new Map<string, number>());
    const changed = state.tabs.filter((tab) => known.get(tab.id) !== (tab.versions?.at(-1)?.n ?? 0));
    const tab = changed.find((candidate) => candidate.id === state.active) ?? changed.at(-1);
    if (tab) missed.push([sessionId, tab.id]);
    else if (rememberedOpen(state)) reopen.push(sessionId);
  }
  return { missed, reopen };
}

export function resyncVisualizeStates(snapshot: readonly VisualizeSessionState[] | null | undefined): void {
  // A complete replacement, holds included (takeSnapshot).
  resetStartupHydrate(true);
  const before = states;
  const beforeEvicted = new Map(evictedSessions);
  evictedSessions.clear();
  rehydrateInFlight = null;
  clearRehydrateRetryTimer();
  const { shown, holdsChanged } = takeSnapshot(snapshot, true);
  const next = new Map<string, VisualizeSessionState>();
  const nextGoneOnly = new Map<string, VisualizeSessionState>();
  for (const state of shown) {
    if (state.tabs.length) {
      nextGoneOnly.delete(state.sessionId);
      next.set(
        state.sessionId,
        shareSession(states.get(state.sessionId), keptLocalActive(state, undefined, beforeEvicted.get(state.sessionId)))
      );
    } else if (state.goneOpens?.length) {
      next.delete(state.sessionId);
      nextGoneOnly.delete(state.sessionId);
      nextGoneOnly.set(state.sessionId, shareSession(goneOnlyStates.get(state.sessionId), goneOnlyRecord(state)));
    } else {
      next.delete(state.sessionId);
      nextGoneOnly.delete(state.sessionId);
    }
  }
  const evictedGoneIds = trimGoneOnlyMap(nextGoneOnly, GONE_ONLY_STATE_LRU_MAX);
  for (const sessionId of evictedGoneIds) {
    evictedSessions.set(sessionId, makeEvictedGoneOnlyEntry());
  }
  const { missed, reopen } = collectResyncReveals(before, beforeEvicted, next);
  for (const [sessionId] of missed) {
    pendingResyncPins.set(sessionId, (pendingResyncPins.get(sessionId) ?? 0) + 1);
  }
  const emptiedEvicted: string[] = [];
  for (const [sessionId, entry] of beforeEvicted) {
    const now = next.get(sessionId);
    if (!now) recentReaderSessions.delete(sessionId);
    if (!now?.tabs.length && entry.versions.size > 0) emptiedEvicted.push(sessionId);
  }
  const sameStates = next.size === states.size && [...next].every(([id, state]) => states.get(id) === state);
  const sameGoneOnly =
    nextGoneOnly.size === goneOnlyStates.size &&
    [...nextGoneOnly].every(([id, state]) => goneOnlyStates.get(id) === state);
  setGoneOnlyMap(nextGoneOnly);
  if (!sameStates) replaceStates(next, beforeEvicted.keys());
  else {
    for (const [sessionId, entry] of beforeEvicted) {
      if (!entry.goneOnly) pruneSessionPaneState(sessionId, next.get(sessionId));
    }
    if (holdsChanged || beforeEvicted.size > 0 || !sameGoneOnly || evictedGoneIds.length > 0) emit();
  }
  for (const sessionId of emptiedEvicted) notifyEmptied(sessionId);
  if (!sameStates || !sameGoneOnly) enforceRendererCacheBudget();
  if (!missed.length && !reopen.length) return;
  const timer = setTimeout(() => {
    resyncTimers.delete(timer);
    try {
      for (const [sessionId, tabId] of missed) showUpdatedTab(sessionId, tabId);
      for (const sessionId of reopen) {
        const evicted = evictedSessions.get(sessionId);
        if (states.has(sessionId) || (evicted && !evicted.goneOnly)) requestReveal(sessionId);
      }
    } finally {
      for (const [sessionId] of missed) countDown(pendingResyncPins, sessionId);
    }
    if (missed.length) enforceRendererCacheBudget();
  }, 0);
  unrefTimer(timer);
  resyncTimers.add(timer);
}

/** Subscribe to main once; a reloaded renderer first reads the current tabs. */
function connect(): void {
  if (connected) return;
  const api = typeof window === 'undefined' ? undefined : window.mixdogDesktop;
  if (!api?.onVisualizeChanged) return;
  connected = true;
  const targetWindow = window;
  bootTouchedSessions = new Set();
  const stopChanged = api.onVisualizeChanged(applyVisualizeEvent);
  let initialRead: Promise<VisualizeSessionState[]> | undefined;
  let initialThrew = false;
  try {
    initialRead = api.visualizeState?.();
  } catch {
    initialThrew = true;
  }
  if (initialThrew) {
    startupHydrateFailed = true;
    endBootTouch();
  } else if (initialRead) {
    const request = Promise.resolve(initialRead)
      .then((snapshot) => {
        if (startupHydrateRequest !== request) return;
        startupHydrateRequest = null;
        hydrateVisualizeStates(snapshot);
        emit();
      })
      .catch(() => {
        if (startupHydrateRequest !== request) return;
        startupHydrateRequest = null;
        startupHydrateFailed = true;
        endBootTouch();
        emit();
      });
    startupHydrateRequest = request;
  } else {
    startupHydrateSettled = true;
    endBootTouch();
    emit();
  }
  // Remote clients only (the desktop never fires these): re-read after a
  // reconnect or a state gap.
  const resync = () => {
    void api
      .visualizeState?.()
      .then(resyncVisualizeStates)
      .catch(() => {
        let shouldRetry = false;
        for (const [, entry] of evictedSessions) {
          if (!entry.failed) continue;
          entry.retries = 0;
          shouldRetry = true;
        }
        if (shouldRetry) scheduleRehydrateRetry();
      });
  };
  targetWindow.addEventListener?.('mixdog:remote-reconnected', resync);
  targetWindow.addEventListener?.('mixdog:remote-state-gap', resync);
  // The phone's visualize adapter asks for the same read when it knows events may have been missed (a dropped part sequence, a core
  // it follows through its section).
  targetWindow.addEventListener?.('mixdog:visualize-resync', resync);
  disconnectHost = () => {
    connected = false;
    disconnectHost = null;
    resetStartupHydrate(false);
    if (typeof stopChanged === 'function') stopChanged();
    targetWindow.removeEventListener?.('mixdog:remote-reconnected', resync);
    targetWindow.removeEventListener?.('mixdog:remote-state-gap', resync);
    targetWindow.removeEventListener?.('mixdog:visualize-resync', resync);
  };
}

/** Subscribe to store changes (exported for tests). */
export function subscribe(listener: Listener): () => void {
  connect();
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function visualizeStateFor(sessionId: string): VisualizeSessionState {
  return states.get(sessionId) ?? evictedSessions.get(sessionId)?.placeholder ?? goneOnlyStates.get(sessionId) ?? EMPTY;
}

/** Whether `sessionId`'s visualize state was evicted and is waiting on rehydration from main. */
export function isVisualizeStateRehydrating(sessionId: string): boolean {
  const entry = evictedSessions.get(sessionId);
  return Boolean(entry && !entry.failed);
}

/** Whether `sessionId`'s panel state is unknown (evicted/rehydrating/failed, cold start before initial hydrate
 *  answers, or initial hydrate in-flight/failed). */
export function isVisualizeStatePending(sessionId: string): boolean {
  if (!sessionId) return false;
  if (evictedSessions.has(sessionId)) return true;
  if (states.has(sessionId) || goneOnlyStates.has(sessionId) || bootTouchedSessions?.has(sessionId)) return false;
  if (startupHydrateRequest !== null || startupHydrateFailed) return true;
  return !connected && !startupHydrateSettled && hostSupportsStartupHydrate();
}

/** Waits for an in-flight or failed boot hydrate / evicted rehydration of `sessionId` before deciding whether a tab
 *  is open. Returns true only once the session's panel state is known/settled. */
export async function awaitVisualizeStateReady(sessionId: string): Promise<boolean> {
  if (!sessionId) return true;
  if (!connected && !startupHydrateSettled && hostSupportsStartupHydrate()) connect();
  if (!states.has(sessionId) && !goneOnlyStates.has(sessionId)) {
    if (startupHydrateRequest === null && startupHydrateFailed) retryStartupHydrate();
    if (startupHydrateRequest !== null) await startupHydrateRequest;
  }
  if (evictedSessions.has(sessionId)) await rehydrateEvictedNow(sessionId);
  return !isVisualizeStatePending(sessionId);
}

/** Reads main's snapshot again after the boot hydrate failed, as the new `startupHydrateRequest`. */
function retryStartupHydrate(): void {
  const api = typeof window === 'undefined' ? undefined : window.mixdogDesktop;
  if (!api?.visualizeState) return;
  const request = Promise.resolve()
    .then(() => api.visualizeState?.())
    .then((snapshot) => {
      if (startupHydrateRequest !== request) return;
      startupHydrateRequest = null;
      if (!snapshot) {
        startupHydrateFailed = true;
        emit();
        return;
      }
      hydrateVisualizeStates(snapshot);
      emit();
    })
    .catch(() => {
      if (startupHydrateRequest !== request) return;
      startupHydrateRequest = null;
      startupHydrateFailed = true;
      emit();
    });
  startupHydrateRequest = request;
  emit();
}

/** Waits out a rehydration in flight, then reads the evicted `sessionId` back from main now, failed or not. */
async function rehydrateEvictedNow(sessionId: string): Promise<void> {
  if (rehydrateInFlight) await rehydrateInFlight;
  const stillEvicted = evictedSessions.get(sessionId);
  if (!stillEvicted) return;
  if (stillEvicted.failed) {
    stillEvicted.failed = false;
    stillEvicted.retries = 0;
    clearRehydrateRetryIfIdle();
  }
  // Ensure this session is treated as active for the on-demand rehydration fetch.
  sessionReaders.set(sessionId, (sessionReaders.get(sessionId) ?? 0) + 1);
  try {
    rehydrateEvicted();
    if (rehydrateInFlight) await rehydrateInFlight;
  } finally {
    countDown(sessionReaders, sessionId);
  }
}

export function useVisualizeStatePending(sessionId: string): boolean {
  return useSyncExternalStore(
    subscribe,
    () => isVisualizeStatePending(sessionId),
    () => false
  );
}

/** What the panel says while it has no tab: `loading` while the state is still read, `failed` once the reads gave up,
 *  `none` when the session has none. */
export function useVisualizeEmptyReason(sessionId: string): 'loading' | 'failed' | 'none' {
  return useSyncExternalStore(
    subscribe,
    () => {
      if (!isVisualizeStatePending(sessionId)) return 'none';
      const entry = evictedSessions.get(sessionId);
      const failed = entry
        ? entry.failed && entry.retries > REHYDRATE_MAX_RETRIES
        : startupHydrateFailed && startupHydrateRequest === null;
      return failed ? 'failed' : 'loading';
    },
    () => 'none'
  );
}

export function useVisualizeState(sessionId: string): VisualizeSessionState {
  const surfaceActive = useSurfaceActive();
  const subscribeSession = useCallback(
    (listener: Listener) => {
      const unsubscribe = subscribe(listener);
      if (!sessionId || !surfaceActive) return unsubscribe;
      const prevReaders = sessionReaders.get(sessionId) ?? 0;
      sessionReaders.set(sessionId, prevReaders + 1);
      touchRecentReader(sessionId);
      const evicted = touchSession(sessionId);
      if (evicted) {
        if (evicted.goneOnly && evicted.failed && evicted.retries > REHYDRATE_MAX_RETRIES && prevReaders === 0) {
          evicted.failed = false;
          evicted.retries = 0;
        }
        if (!evicted.failed) rehydrateEvicted();
      }
      return () => {
        unsubscribe();
        if (!countDown(sessionReaders, sessionId)) touchRecentReader(sessionId);
      };
    },
    [sessionId, surfaceActive]
  );
  return useSyncExternalStore(
    subscribeSession,
    () => visualizeStateFor(sessionId),
    () => EMPTY
  );
}

/** While main keeps a running agent turn's work back: when the oldest turn
 *  not shown yet started (ms); else null. */
export function visualizeHeldSince(sessionId: string): number | null {
  return heldSince.get(sessionId) ?? null;
}

/** Chat cards of the running turn's opens wait for its end (see
 *  `visualizeHeldSince`): none is drawn, or changes, while the turn runs. */
export function useVisualizeHeldSince(sessionId: string): number | null {
  return useSyncExternalStore(
    subscribe,
    () => visualizeHeldSince(sessionId),
    () => null
  );
}

/** Tool call ids held by the session's running turn(s), or null when none. */
export function visualizeHeldCalls(sessionId: string): ReadonlySet<string> | null {
  return heldCalls.get(sessionId) ?? null;
}

export function useVisualizeHeldCalls(sessionId: string): ReadonlySet<string> | null {
  return useSyncExternalStore(
    subscribe,
    () => visualizeHeldCalls(sessionId),
    () => null
  );
}

/** True once any session has visualize tabs: the dock toggle appears then. */
export function useVisualizeAvailable(): boolean {
  return useSyncExternalStore(subscribe, hasAvailableVisuals, () => false);
}

/** The app shell reveals a session's visualize panel through this. */
export function onVisualizeRevealRequested(listener: RevealListener): () => void {
  connect();
  revealListeners.add(listener);
  const pending = [...pendingReveals];
  pendingReveals.clear();
  for (const sessionId of pending) listener(sessionId);
  return () => {
    revealListeners.delete(listener);
  };
}

/** The user closed the panel: a renderer reload or a remote resume does not
 *  bring it back (the next agent open or update still does). */
export function suppressVisualizeReveal(sessionId: string): void {
  if (!sessionId) return;
  forgetVisualizeMissing(sessionId);
  const memory = panelMemory();
  memory.closed.add(sessionId);
  memory.open.delete(sessionId);
  savePanelMemory();
}

/** The user opened the panel again: agent opens may reveal it once more. */
export function allowVisualizeReveal(sessionId: string): void {
  takeHostPick(sessionId);
  if (panelMemory().closed.delete(sessionId)) savePanelMemory();
}

export function visualizeRevealSuppressed(sessionId: string): boolean {
  return panelMemory().closed.has(sessionId);
}

/** The session's visualize panel is on screen: remembered across a reload. */
export function markVisualizePanelShown(sessionId: string): void {
  if (!sessionId) return;
  const memory = panelMemory();
  if (memory.open.has(sessionId) && !memory.closed.has(sessionId)) return;
  memory.open.add(sessionId);
  memory.closed.delete(sessionId);
  savePanelMemory();
}

/** The session's panel moved to another view: a reload leaves it there. */
export function markVisualizePanelHidden(sessionId: string): void {
  if (panelMemory().open.delete(sessionId)) savePanelMemory();
}

/** Below this body width, 2-3 panes stack instead of sharing the width. */
export const VISUALIZE_SIDE_BY_SIDE_MIN_WIDTH = 2 * 360;

export function visualizePanesStacked(bodyWidth: number, paneCount: number): boolean {
  return paneCount > 1 && bodyWidth > 0 && bodyWidth < VISUALIZE_SIDE_BY_SIDE_MIN_WIDTH;
}

interface VisualizeHeaderAction {
  id: string;
  inline?: boolean;
  checkbox?: boolean;
  separatorBefore?: boolean;
  submenu?: readonly unknown[];
  attention?: boolean;
}

/** The header's order: the inline comment toggle, then ⋯ in groups — the
 *  view toggles, the tab's state (versions, a running turn), the exports,
 *  and the zoom bar last. */
export function visualizeHeaderActions<T extends VisualizeHeaderAction>(actions: readonly T[]): T[] {
  const menu = actions.filter((action) => !action.inline);
  const zoomBar = menu.filter((action) => action.id === 'zoom-bar');
  const rest = menu.filter((action) => action.id !== 'zoom-bar');
  const state = (action: T) => !action.checkbox && Boolean(action.submenu || action.attention);
  const groups = [
    rest.filter((action) => action.checkbox),
    rest.filter(state),
    rest.filter((action) => !action.checkbox && !state(action)),
    zoomBar,
  ];
  const ordered: T[] = [];
  for (const group of groups) {
    group.forEach((action, index) => {
      ordered.push(index === 0 && ordered.length ? { ...action, separatorBefore: true } : action);
    });
  }
  return [...actions.filter((action) => action.inline), ...ordered];
}

/** A tab's tooltip: its full label, then every target it shows. */
export function visualizeTabTooltip(tab: Pick<VisualizeSessionState['tabs'][number], 'label' | 'panes'>): string {
  return [tab.label, ...tab.panes.map((pane) => pane.target)].join('\n');
}

/** A chat card's file is gone: the panel comes forward and its body says so. */
export function showVisualizeMissing(sessionId: string, target: string): void {
  if (!visualizeStandsHere(sessionId)) {
    tellVisualizeWindows({ type: 'missing', sessionId, target });
    requestReveal(sessionId);
    return;
  }
  missingOpens.set(sessionId, { target, active: visualizeStateFor(sessionId).active });
  allowVisualizeReveal(sessionId);
  emit();
  requestReveal(sessionId);
}

function forgetVisualizeMissing(sessionId: string): void {
  if (missingOpens.delete(sessionId)) emit();
}

/** The gone file the panel's body names, or '' while it shows its tab. */
function visualizeMissingTarget(sessionId: string): string {
  return missingOpens.get(sessionId)?.target ?? '';
}

export function useVisualizeMissingTarget(sessionId: string): string {
  return useSyncExternalStore(
    subscribe,
    () => visualizeMissingTarget(sessionId),
    () => ''
  );
}

/** The user picked `tabId` (the tab strip, a chat card): it holds the panel
 *  against opens and updates of other tabs while the panel stays on screen. */
export function activateVisualizeTab(sessionId: string, tabId: string): void {
  if (!visualizeStandsHere(sessionId, tabId)) {
    tellVisualizeWindows({ type: 'pick', sessionId, tabId });
    return;
  }
  forgetVisualizeMissing(sessionId);
  userPicks.set(sessionId, tabId);
  hostPicks.delete(sessionId);
  setUpdated(sessionId, tabId, false);
  const state = states.get(sessionId);
  if (state && state.active !== tabId) setState({ ...state, active: tabId });
  else {
    const evicted = evictedSessions.get(sessionId);
    if (evicted && !evicted.goneOnly) evicted.active = tabId;
  }
  sendActivate(sessionId, tabId);
}

/** A chat card click on a live tab: the user's own request, so it lifts the
 *  user-closed rule, selects the tab and reveals the session's panel. */
export function revealVisualizeTab(sessionId: string, tabId: string): void {
  allowVisualizeReveal(sessionId);
  activateVisualizeTab(sessionId, tabId);
  requestReveal(sessionId);
}

/** A chat card click on a closed tab: open the same file targets again (no
 *  agent turn); main's open then reveals the panel, which the click allowed. */
export function reopenVisualizeTargets(
  sessionId: string,
  tabId: string,
  targets: string[],
  label = '',
  { exact = false }: { exact?: boolean } = {}
): Promise<void> {
  const matches = (tab: VisualizeTabView) => {
    const live = livePanes(tab);
    return (
      live.length === targets.length && live.every((pane, index) => sameTarget(pane.target, targets[index], exact))
    );
  };
  return userOpen(sessionId, matches, () =>
    window.mixdogDesktop?.visualizeCommand?.({
      sessionId,
      tabId,
      action: 'reopen',
      targets,
      ...(label ? { label } : {}),
    })
  );
}

function expectPreview(sessionId: string, target: string, exact: boolean, silent: boolean): UserOpen {
  const request: UserOpen = {
    matches: (tab) => {
      const live = livePanes(tab);
      return live.length === 1 && sameTarget(live[0].target, target, exact);
    },
    expires: Date.now() + USER_OPEN_TTL_MS,
    ...(silent ? { silent: true } : {}),
  };
  previewOpens.set(sessionId, [...(previewOpens.get(sessionId) ?? []), request]);
  return request;
}

export async function openTurnPreviews(
  sessionId: string,
  targets: readonly string[],
  { reveal = true, exactTargets }: { reveal?: boolean; exactTargets?: ReadonlySet<string> } = {}
): Promise<void> {
  for (const target of targets) {
    const exact = Boolean(exactTargets?.has(target));
    const request = expectPreview(sessionId, target, exact, !reveal);
    if (!visualizeStandsHere(sessionId))
      tellVisualizeWindows({ type: 'preview', sessionId, target, exact, silent: !reveal });
    try {
      await window.mixdogDesktop?.visualizeCommand?.({
        sessionId,
        tabId: 'preview',
        action: 'reopen',
        targets: [target],
      });
    } catch (error) {
      const left = (previewOpens.get(sessionId) ?? []).filter((open) => open !== request);
      if (left.length) previewOpens.set(sessionId, left);
      else previewOpens.delete(sessionId);
      console.warn(`turn preview did not open (${target}):`, error instanceof Error ? error.message : error);
    }
  }
}

/** The host's reuse identity of inline content (main `inlineKey`): its
 *  title, else its kind and exact source (main hashes the source). */
function sameInlineIdentity(a: VisualizeInlineContent, b: VisualizeInlineContent): boolean {
  if (a.title || b.title) return a.title === b.title;
  return a.kind === b.kind && a.source === b.source;
}

function userOpen(
  sessionId: string,
  matches: (tab: VisualizeTabView) => boolean,
  send: () => Promise<unknown> | undefined
): Promise<void> {
  const live = states.get(sessionId)?.tabs.find(matches);
  if (live) {
    revealVisualizeTab(sessionId, live.id);
    return Promise.resolve();
  }
  return awaitUserOpen(sessionId, matches, send);
}

/** Sends a user's open request and lets the open of exactly the tab
 *  `matches` names (within USER_OPEN_TTL_MS) show the panel. */
function awaitUserOpen(
  sessionId: string,
  matches: (tab: VisualizeTabView) => boolean,
  send: () => Promise<unknown> | undefined
): Promise<void> {
  allowVisualizeReveal(sessionId);
  const sent = send();
  if (!sent) return Promise.resolve();
  const pending: UserOpen = { matches, expires: Date.now() + USER_OPEN_TTL_MS };
  userOpens.set(sessionId, pending);
  return sent.then(
    () => undefined,
    (error) => {
      if (userOpens.get(sessionId) === pending) userOpens.delete(sessionId);
      throw error;
    }
  );
}

/** The same for a closed inline tab: open its stored content again. */
export function reopenVisualizeContent(
  sessionId: string,
  tabId: string,
  content: VisualizeInlineContent,
  label = ''
): Promise<void> {
  const matches = (tab: VisualizeTabView) => {
    const live = livePanes(tab);
    const shown = live[0]?.inline;
    return live.length === 1 && !!shown && sameInlineIdentity(shown, content);
  };
  return userOpen(sessionId, matches, () =>
    window.mixdogDesktop?.visualizeCommand?.({
      sessionId,
      tabId,
      action: 'reopen',
      targets: [],
      content,
      ...(label ? { label } : {}),
    })
  );
}

/** "All visuals": select history entry `entry`'s open tab, or open it again
 *  when closed (no agent turn). The user's own request, so it lifts the
 *  user-closed rule like a chat card press. */
export function openVisualizeHistory(sessionId: string, entry: string): Promise<void> {
  const send = () => window.mixdogDesktop?.visualizeCommand?.({ sessionId, tabId: '', action: 'history', entry });
  const item = states.get(sessionId)?.history?.find((candidate) => candidate.id === entry);
  if (item?.open) {
    // Open already: main only selects it and reveals nothing, so the panel
    // is shown now (its selection follows main's state) and nothing waits.
    allowVisualizeReveal(sessionId);
    requestReveal(sessionId);
    return send()?.then(() => undefined) ?? Promise.resolve();
  }
  // Closed: main opens it as a new tab under the entry's label.
  return awaitUserOpen(sessionId, (tab) => tab.label === item?.label, send);
}

/** Export displayed pane `pane` of a tab (see `DesktopVisualizeTabCommand`);
 *  resolves with where it went, or nothing. */
export async function exportVisualizeTab(
  sessionId: string,
  tabId: string,
  format: 'png' | 'pdf' | 'project',
  pane: number
): Promise<VisualizeCommandResult | undefined> {
  return (
    (await window.mixdogDesktop?.visualizeCommand?.({ sessionId, tabId, action: 'export', format, pane })) || undefined
  );
}

/** The displayed pane the toolbar's export acts on: the live one while a
 *  kept version sits beside it, else the first. */
export function visualizeExportPane(tab: Pick<VisualizeSessionState['tabs'][number], 'compare' | 'panes'>): number {
  return tab.compare ? Math.max(0, tab.panes.length - 1) : 0;
}

/** When a list entry was opened: the time today, else the date and time. */
export function visualizeHistoryTime(at: number, now: number = Date.now()): string {
  const date = new Date(at);
  const time = date.toLocaleTimeString(uiFormatLocale(), {
    hour: '2-digit',
    minute: '2-digit',
    ...timeFormatOptions(),
  });
  return date.toDateString() === new Date(now).toDateString()
    ? time
    : `${date.toLocaleDateString(uiFormatLocale(), { month: 'short', day: 'numeric' })} ${time}`;
}

export function closeVisualizeTab(sessionId: string, tabId: string): void {
  void window.mixdogDesktop?.visualizeCommand?.({ sessionId, tabId, action: 'close' })?.catch(() => {});
}

type VisualizeTabState = VisualizeSessionState['tabs'][number];

/** The version stepper's position: the shown version (the newest when live,
 *  or null when live content was not kept as a version) and the newest; null
 *  while the tab keeps fewer than two versions and live is kept. */
export function visualizeVersionPosition(tab: Pick<VisualizeTabState, 'versions' | 'version' | 'liveUnkept'>): {
  shown: number | null;
  newest: number;
} | null {
  const list = tab.versions ?? [];
  const newest = list.at(-1)?.n;
  if (newest === undefined || (list.length < 2 && tab.version == null && !tab.liveUnkept)) return null;
  return { shown: tab.version ?? (tab.liveUnkept ? null : newest), newest };
}

/** The version one step older (-1) or newer (+1) than the shown one: a kept
 *  version number, null for live (stepping onto the newest when kept, or past
 *  the newest when live is unkept), or undefined when there is none that way. */
export function visualizeVersionStep(
  tab: Pick<VisualizeTabState, 'versions' | 'version' | 'liveUnkept'>,
  direction: -1 | 1
): number | null | undefined {
  const list = tab.versions ?? [];
  const position = visualizeVersionPosition(tab);
  if (!position) return undefined;
  if (position.shown === null) {
    return direction === -1 ? position.newest : undefined;
  }
  const index = list.findIndex((version) => version.n === position.shown);
  if (index < 0) return undefined;
  const next = list[index + direction];
  if (!next) return direction === 1 && tab.liveUnkept ? null : undefined;
  return !tab.liveUnkept && next.n === position.newest ? null : next.n;
}

/** Show kept version `version` (null = back to live), beside live when
 *  `compare`; rejects when the host cannot (an evicted version, a tab the
 *  running turn has changed or closed). */
export async function requestVisualizeVersion(
  sessionId: string,
  tabId: string,
  version: number | null,
  compare = false
): Promise<void> {
  await window.mixdogDesktop?.visualizeCommand?.({
    sessionId,
    tabId,
    action: 'version',
    version,
    ...(compare ? { compare: true } : {}),
  });
}

/** The card picture of the tab's version `version`; undefined when it has none
 *  or the host cannot say. */
export async function readVisualizeVersionThumbnail(
  sessionId: string,
  tabId: string,
  version: number
): Promise<ThumbnailPicture | undefined> {
  const result = await window.mixdogDesktop?.visualizeCommand?.({ sessionId, tabId, action: 'thumbnail', version });
  const url = visualizeThumbnail(result?.thumbnail);
  return url ? { url, temporary: result?.thumbnailOffline === true } : undefined;
}

/** Toggle Compare: on from live compares the previous version with live.
 *  Rejects as `requestVisualizeVersion` does. */
export function toggleVisualizeCompare(sessionId: string, tab: VisualizeTabState): Promise<void> {
  if (tab.compare) return requestVisualizeVersion(sessionId, tab.id, tab.version ?? null);
  const version = tab.version ?? visualizeVersionStep(tab, -1);
  return typeof version === 'number' ? requestVisualizeVersion(sessionId, tab.id, version, true) : Promise.resolve();
}

/** An inline pane (displayed index `pane`) finished rendering; `error` is why
 *  it could not, which main lists with the tab's page problems. */
export function reportVisualizeRender(
  sessionId: string,
  tabId: string,
  pane: number,
  renderId: string | undefined,
  error?: string
): void {
  // Panes carry the id issued for this render (the desktop window's, or a
  // paired client's own); older hosts issue none to remote clients.
  if (!renderId) return;
  void window.mixdogDesktop
    ?.visualizeCommand?.({
      sessionId,
      tabId,
      action: 'render',
      pane,
      renderId,
      ...(error ? { error: error.slice(0, 2000) } : {}),
    })
    ?.catch(() => {});
}

/** A remote page frame refused an outside request (`url`, asked for by
 *  `resource`): the host lists it with the tab's page problems. */
export function reportVisualizeBlockedNetwork(
  sessionId: string,
  tabId: string,
  pane: number,
  url: string,
  resource: string
): void {
  void window.mixdogDesktop
    ?.visualizeCommand?.({ sessionId, tabId, action: 'blocked', pane, url, resource })
    ?.catch(() => {});
}

/** Write kept version `version` back to the project files, with the page
 *  `assets` the confirm listed (callers confirm). */
export function restoreVisualizeVersion(
  sessionId: string,
  tabId: string,
  version: number,
  assets: string[] = []
): Promise<void> {
  return (
    window.mixdogDesktop
      ?.visualizeCommand?.({
        sessionId,
        tabId,
        action: 'restore',
        version,
        ...(assets.length ? { assets } : {}),
      })
      ?.then(() => undefined) ?? Promise.resolve()
  );
}

// What the session's other windows tell this one.
onVisualizeNote('pick', ({ sessionId, tabId }) => {
  if (visualizeStandsHere(sessionId, tabId)) activateVisualizeTab(sessionId, tabId);
});
onVisualizeNote('preview', ({ sessionId, target, exact, silent }) => {
  if (visualizeStandsHere(sessionId)) expectPreview(sessionId, target, exact, silent);
});
onVisualizeNote('missing', ({ sessionId, target }) => {
  if (visualizeStandsHere(sessionId)) showVisualizeMissing(sessionId, target);
});
onVisualizeNote('closed', ({ sessionId }) => suppressVisualizeReveal(sessionId));
onVisualizeNote('link', ({ sessionId, url }) => {
  if (visualizeConversationHere(sessionId) && browserPageRequestsAvailable())
    requestBrowserPage(sessionId, url, { newTab: true });
});

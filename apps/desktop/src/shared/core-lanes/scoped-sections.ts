// Sections carried by scoped feeds (`media:<jobId>`, desktop-services.md §2.1, SPEC R14): the core keeps these out of the app
// snapshot and delivers them on the feed of the request that needs them. This turns a scoped feed's section notifications
// and snapshots into the `(section, key)` changes a window's mirror folds, so the window reads them like app sections.
import type { DesktopSectionChange, DesktopSectionEntry, DesktopSectionsPush } from '../contract-sections';
import { SECTION_NAMES } from '../contract-sections';

export interface ScopedFeedWindow {
  push(push: DesktopSectionsPush): void;
  feedLost?(feedId: string): void;
}

export interface ScopedFeedState {
  /** The sections the feed delivered and still holds, by `section\0key`: what a window that starts watching is given. */
  readonly held: Map<string, DesktopSectionEntry>;
  /** True once the current connection's `feed/snapshot` has been folded into `held`. */
  snapshotApplied?: boolean;
}

export interface ScopedFeedRoute<W extends ScopedFeedWindow = ScopedFeedWindow> extends ScopedFeedState {
  /** The windows watching the feed. */
  readonly windows: Set<W>;
}

export type ScopedFeedEvent = 'snapshot' | 'absent' | 'reset';

export interface ScopedFeedSignal {
  readonly feedId: string;
  readonly event: ScopedFeedEvent;
}

export type ScopedFeedPush = Extract<DesktopSectionsPush, { kind: 'sections' }> & {
  readonly scopedFeed?: ScopedFeedSignal;
};

export function scopedFeedPush(
  changes: readonly DesktopSectionChange[],
  scopedFeed?: ScopedFeedSignal
): ScopedFeedPush {
  return scopedFeed ? { kind: 'sections', changes, scopedFeed } : { kind: 'sections', changes };
}

export function scopedFeedSignalOf(push: DesktopSectionsPush): ScopedFeedSignal | undefined {
  return push.kind === 'sections' ? (push as ScopedFeedPush).scopedFeed : undefined;
}

export function scopedNotificationFeedId(notification: {
  method: string;
  params?: unknown;
  feed?: { id: string };
}): string | undefined {
  if (notification.feed?.id !== undefined) return notification.feed.id;
  const { method, params } = notification;
  if (
    (method === 'feed/snapshot' || method === 'feed/closed' || method === 'feed/ended') &&
    params &&
    typeof params === 'object' &&
    typeof (params as { feedId?: unknown }).feedId === 'string'
  ) {
    return (params as { feedId: string }).feedId;
  }
  return undefined;
}

interface SectionUpdateParams {
  readonly section: string;
  readonly key: string | null;
  readonly revision: number;
  readonly value?: unknown;
  readonly removed?: true;
}

const isSectionUpdate = (params: unknown): params is SectionUpdateParams => {
  const p = params as Partial<SectionUpdateParams> | null;
  return (
    typeof p === 'object' &&
    p !== null &&
    typeof p.section === 'string' &&
    (SECTION_NAMES as readonly string[]).includes(p.section) &&
    typeof p.revision === 'number' &&
    (p.key === null || typeof p.key === 'string')
  );
};

export const scopedSectionSlot = (section: string, key: string | null): string => `${section}\0${key ?? ''}`;

function apply(route: ScopedFeedState, update: SectionUpdateParams, fromSnapshot = false): DesktopSectionChange[] {
  const { section, key, revision } = update;
  if (update.removed === true) {
    route.held.delete(scopedSectionSlot(section, key));
    return [{ section, key, entry: null }];
  }
  // A stub (a value too large to push) is paged by the section's own list method; a job snapshot is always inline.
  if (!('value' in update)) return [];
  const entry: DesktopSectionEntry = fromSnapshot
    ? { section, key, revision, value: update.value, fromSnapshot: true }
    : { section, key, revision, value: update.value };
  route.held.set(scopedSectionSlot(section, key), entry);
  return [{ section, key, entry }];
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value);

/** Extracts section updates from either `state.sections` arrays (`ScopedSectionsView`) or
 *  `{ [section]: { [key]: { revision, value } } }` maps (`lsp:<root>`). Returns `null` when
 *  `params.state` is not a section snapshot. */
function snapshotUpdates(params: unknown): SectionUpdateParams[] | null {
  const state = (params as { state?: unknown } | null)?.state;
  if (!isRecord(state)) return null;
  if (Array.isArray(state.sections)) return state.sections.filter(isSectionUpdate);
  const entries = Object.entries(state);
  if (entries.length === 0) return [];
  let recognized = false;
  const updates: SectionUpdateParams[] = [];
  for (const [section, rows] of entries) {
    if (!(SECTION_NAMES as readonly string[]).includes(section) || !isRecord(rows)) continue;
    recognized = true;
    for (const [key, row] of Object.entries(rows)) {
      if (!isRecord(row) || typeof row.revision !== 'number' || !('value' in row)) continue;
      updates.push({ section, key, revision: row.revision, value: row.value });
    }
  }
  return recognized ? updates : null;
}

function heldSlotsOf(routes: Iterable<ScopedFeedState>): Set<string> {
  const slots = new Set<string>();
  for (const route of routes) {
    for (const id of route.held.keys()) slots.add(id);
  }
  return slots;
}

/** Removes only the keys held by `route` that no other route still watched by the same window holds. */
export function scopedRemovalsExcluding(
  route: ScopedFeedState,
  otherRoutes: Iterable<ScopedFeedState>
): DesktopSectionChange[] {
  if (route.held.size === 0) return [];
  const stillHeld = heldSlotsOf(otherRoutes);
  const changes: DesktopSectionChange[] = [];
  for (const [id, { section, key }] of route.held) {
    if (!stillHeld.has(id)) changes.push({ section, key, entry: null });
  }
  return changes;
}

/** Drops any removal (`entry: null`) for a key another watched route still holds. */
export function filterScopedRemovals(
  changes: readonly DesktopSectionChange[],
  otherRoutes: Iterable<ScopedFeedState>
): DesktopSectionChange[] {
  if (!changes.some((change) => change.entry === null)) return [...changes];
  const stillHeld = heldSlotsOf(otherRoutes);
  if (stillHeld.size === 0) return [...changes];
  return changes.filter(
    (change) => change.entry !== null || !stillHeld.has(scopedSectionSlot(change.section, change.key))
  );
}

/** Deduplicates held entries across overlapping watched feeds, keeping the highest revision per `(section, key)`. */
export function scopedHeldEntries(routes: Iterable<ScopedFeedState>): DesktopSectionEntry[] {
  const bySlot = new Map<string, DesktopSectionEntry>();
  for (const route of routes) {
    for (const [id, entry] of route.held) {
      const current = bySlot.get(id);
      if (!current || entry.revision > current.revision) bySlot.set(id, entry);
    }
  }
  return [...bySlot.values()];
}

/** Folds one scoped-feed notification into `route`, returning the section changes and whether a section snapshot landed. */
export function scopedSectionUpdate(
  route: ScopedFeedState,
  method: string,
  params: unknown
): { changes: DesktopSectionChange[]; snapshot: boolean } {
  if (method === 'feed/snapshot') {
    const updates = snapshotUpdates(params);
    if (!updates) return { changes: [], snapshot: false };
    route.snapshotApplied = true;
    const before = new Map(route.held);
    route.held.clear();
    const changes = updates.flatMap((update) => apply(route, update, true));
    for (const [id, gone] of before) {
      if (!route.held.has(id)) changes.push({ section: gone.section, key: gone.key, entry: null });
    }
    return { changes, snapshot: true };
  }
  return { changes: isSectionUpdate(params) ? apply(route, params) : [], snapshot: false };
}

/** The changes a scoped feed's notification makes: a section update is one change; `feed/snapshot` is the feed's whole
 *  state, so what the feed held before and the snapshot lacks is removed. Other notifications change nothing. */
export function scopedSectionChanges(route: ScopedFeedState, method: string, params: unknown): DesktopSectionChange[] {
  return scopedSectionUpdate(route, method, params).changes;
}

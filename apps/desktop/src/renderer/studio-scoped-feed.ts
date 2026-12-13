import type { DesktopSectionsPush } from '../shared/contract-sections';
import { scopedFeedSignalOf } from '../shared/core-lanes/scoped-sections';
import type { StudioApi } from './studio-support';

type ScopedFeedLease = {
  count: number;
  absent: boolean;
  snapshotReady: boolean;
  subscribe: Promise<{ absent?: boolean }>;
};
export type ScopedFeedLeaseHandle = {
  subscribe: Promise<{ absent?: boolean }>;
  isSnapshotReady: () => boolean;
  markDropped: () => void;
  release: () => void;
};
type ScopedFeedHost = {
  leases: Map<string, ScopedFeedLease>;
  listeners: Set<(push: DesktopSectionsPush) => void>;
  unsubscribe?: () => void;
};
const scopedFeedHosts = new WeakMap<object, ScopedFeedHost>();

function getScopedFeedHost(sectionsApi: NonNullable<StudioApi['sections']>): ScopedFeedHost {
  let host = scopedFeedHosts.get(sectionsApi);
  if (!host) {
    host = { leases: new Map(), listeners: new Set() };
    scopedFeedHosts.set(sectionsApi, host);
  }
  return host;
}

function trackLeaseReadiness(host: ScopedFeedHost, push: DesktopSectionsPush): void {
  if (push.kind === 'status' && push.status !== 'ready') {
    for (const lease of host.leases.values()) lease.snapshotReady = false;
    return;
  }
  const signal = scopedFeedSignalOf(push);
  const lease = signal ? host.leases.get(signal.feedId) : undefined;
  if (!signal || !lease) return;
  if (signal.event === 'snapshot') lease.snapshotReady = true;
  else if (signal.event === 'reset') lease.snapshotReady = false;
  else if (signal.event === 'absent') {
    lease.absent = true;
    lease.snapshotReady = false;
    host.leases.delete(signal.feedId);
  }
}

function attachScopedFeedHost(sectionsApi: NonNullable<StudioApi['sections']>, host: ScopedFeedHost): void {
  if (host.unsubscribe || typeof sectionsApi.subscribe !== 'function') return;
  let attaching = true;
  host.unsubscribe = sectionsApi.subscribe((push) => {
    if (attaching) return;
    trackLeaseReadiness(host, push);
    for (const listener of [...host.listeners]) listener(push);
  });
  attaching = false;
}

function detachScopedFeedHostIfIdle(host: ScopedFeedHost): void {
  if (host.leases.size > 0 || host.listeners.size > 0) return;
  host.unsubscribe?.();
  host.unsubscribe = undefined;
}

export function subscribeScopedFeedPushes(
  sectionsApi: StudioApi['sections'],
  listener: (push: DesktopSectionsPush) => void
): () => void {
  if (!sectionsApi || typeof sectionsApi.subscribe !== 'function') return () => undefined;
  const host = getScopedFeedHost(sectionsApi);
  host.listeners.add(listener);
  attachScopedFeedHost(sectionsApi, host);
  return () => {
    host.listeners.delete(listener);
    detachScopedFeedHostIfIdle(host);
  };
}

// A window's connection tracks scoped feed watchers per window, not per pane; refcount per (sections host, feedId)
// so closing one split Studio pane does not unsubscribe a feed out from under another.
export function acquireScopedFeed(sectionsApi: StudioApi['sections'], feedId: string): ScopedFeedLeaseHandle {
  if (!sectionsApi || typeof sectionsApi.call !== 'function') {
    return {
      subscribe: Promise.resolve({ absent: false }),
      isSnapshotReady: () => false,
      markDropped: () => undefined,
      release: () => undefined,
    };
  }
  const host = getScopedFeedHost(sectionsApi);
  const hostLeases = host.leases;
  attachScopedFeedHost(sectionsApi, host);
  const existing = hostLeases.get(feedId);
  let lease: ScopedFeedLease;
  if (existing) {
    existing.count += 1;
    lease = existing;
  } else {
    const entry: ScopedFeedLease = {
      count: 1,
      absent: false,
      snapshotReady: false,
      subscribe: Promise.resolve({ absent: false }),
    };
    hostLeases.set(feedId, entry);
    entry.subscribe = Promise.resolve(sectionsApi.call('feed/subscribe', { feedId })).then(
      (answer) => {
        const result = (answer as { absent?: boolean } | undefined) ?? { absent: false };
        if (result.absent) entry.absent = true;
        return result;
      },
      (reason: unknown) => {
        if (hostLeases.get(feedId) === entry) hostLeases.delete(feedId);
        detachScopedFeedHostIfIdle(host);
        throw reason;
      }
    );
    lease = entry;
  }
  let released = false;
  return {
    subscribe: lease.subscribe,
    isSnapshotReady: () => lease.snapshotReady,
    markDropped: () => {
      lease.absent = true;
      lease.snapshotReady = false;
      if (hostLeases.get(feedId) === lease) hostLeases.delete(feedId);
      detachScopedFeedHostIfIdle(host);
    },
    release: () => {
      if (released) return;
      released = true;
      lease.count -= 1;
      if (lease.count > 0) return;
      if (hostLeases.get(feedId) === lease) hostLeases.delete(feedId);
      detachScopedFeedHostIfIdle(host);
      if (lease.absent) return;
      void Promise.resolve(sectionsApi.call('feed/unsubscribe', { feedId })).catch(() => undefined);
    },
  };
}

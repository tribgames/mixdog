import type { DesktopSectionEntry, DesktopSectionsPush } from '../../desktop/src/shared/contract-sections.ts';
import {
  filterScopedRemovals,
  scopedFeedPush,
  scopedHeldEntries,
  scopedNotificationFeedId,
  scopedRemovalsExcluding,
  scopedSectionUpdate,
  type ScopedFeedState,
} from '../../desktop/src/shared/core-lanes/scoped-sections.ts';
import type { Client, SectionLink } from './phone-section-link.ts';

const isAbsentFeed = (error: unknown): boolean => {
  const detail = (error as { detail?: { kind?: unknown; data?: { reason?: unknown } } } | null)?.detail;
  return detail?.kind === 'rpc' && detail.data?.reason === 'invalidParams';
};

export interface PhoneScopedFeeds {
  subscribe(feedId: string): Promise<{ absent: boolean }>;
  unsubscribe(feedId: string): Promise<void>;
  heldEntries(): DesktopSectionEntry[];
}

/** Tracks scoped section feeds (`media:jobs`, `media:<jobId>`) on the phone: folds their notifications into section
 *  pushes (since `ProtocolClient` emits scoped frames as notifications rather than folding them into its store),
 *  includes held entries across snapshots/replaces, and replays active feeds on reconnect and client handover. */
export function createPhoneScopedFeeds(
  link: Pick<SectionLink, 'upWith' | 'rawCall' | 'currentClient'>,
  emit: (push: DesktopSectionsPush) => void
): PhoneScopedFeeds {
  const { rawCall, currentClient } = link;
  type FeedWatch = { route: ScopedFeedState; active: boolean; epoch: number; wake?: () => void };
  const feeds = new Map<string, FeedWatch>();
  let feedEpoch = 0;
  let feedClient: Client | undefined;
  let stopFollow: (() => void) | undefined;

  const stopIdle = (): void => {
    if (feeds.size) return;
    stopFollow?.();
    stopFollow = undefined;
  };

  const cleanupReleased = (client: Client, feedId: string): void => {
    if (client.status.state === 'ready') void rawCall(client, 'feed/unsubscribe', { feedId }).catch(() => undefined);
  };

  const otherRoutes = (excludeFeedId: string): ScopedFeedState[] => {
    const routes: ScopedFeedState[] = [];
    for (const [id, watch] of feeds) {
      if (id !== excludeFeedId) routes.push(watch.route);
    }
    return routes;
  };

  const dropFeed = (feedId: string, notifyAbsent: boolean): void => {
    const watch = feeds.get(feedId);
    if (!watch) return;
    feeds.delete(feedId);
    watch.wake?.();
    stopIdle();
    const changes = scopedRemovalsExcluding(watch.route, otherRoutes(feedId));
    if (notifyAbsent) emit(scopedFeedPush(changes, { feedId, event: 'absent' }));
    else if (changes.length) emit({ kind: 'sections', changes });
  };

  const replay = (feedId: string, watch: FeedWatch): void => {
    const client = feedClient;
    if (client?.status.state !== 'ready' || !watch.active || watch.epoch === feedEpoch) return;
    const epoch = feedEpoch;
    watch.epoch = epoch;
    watch.route.snapshotApplied = false;
    emit(scopedFeedPush([], { feedId, event: 'reset' }));
    void rawCall(client, 'feed/subscribe', { feedId }).then(
      () => {
        if (!feeds.has(feedId)) cleanupReleased(client, feedId);
      },
      (error: unknown) => {
        if (feeds.get(feedId) !== watch || feedEpoch !== epoch || feedClient !== client) return;
        if (isAbsentFeed(error)) {
          dropFeed(feedId, true);
          return;
        }
        emit({
          kind: 'feedError',
          feedId,
          message: error instanceof Error ? error.message : String(error),
        });
      }
    );
  };

  const foldNotification = (raw: unknown): void => {
    const notification = raw as { method: string; params?: unknown; feed?: { id: string } };
    const feedId = scopedNotificationFeedId(notification);
    const watch = feedId === undefined ? undefined : feeds.get(feedId);
    if (!watch || feedId === undefined) return;
    if (notification.method === 'feed/closed' || notification.method === 'feed/ended') {
      dropFeed(feedId, true);
      return;
    }
    const { changes, snapshot } = scopedSectionUpdate(watch.route, notification.method, notification.params);
    const filtered = filterScopedRemovals(changes, otherRoutes(feedId));
    if (filtered.length || snapshot) {
      emit(scopedFeedPush(filtered, snapshot ? { feedId, event: 'snapshot' } : undefined));
    }
  };

  const followFeeds = (): void => {
    if (stopFollow) return;
    stopFollow = link.upWith((client, current) => {
      feedClient = client;
      feedEpoch++;
      for (const watch of feeds.values()) {
        watch.route.snapshotApplied = false;
        watch.wake?.();
      }
      let ready = client.status.state === 'ready';
      if (ready) for (const [id, watch] of feeds) replay(id, watch);
      const off = client.on((event) => {
        if (!current()) return;
        if (event.type === 'notification') {
          foldNotification(event.notification);
          return;
        }
        if (event.type !== 'status') return;
        const next = event.status.state === 'ready';
        if (!next) {
          for (const watch of feeds.values()) watch.route.snapshotApplied = false;
        }
        if (next && !ready) {
          feedEpoch++;
          for (const [id, watch] of feeds) replay(id, watch);
        }
        for (const watch of feeds.values()) watch.wake?.();
        ready = next;
      });
      return () => {
        off();
        if (feedClient === client) feedClient = undefined;
      };
    });
  };

  const subscribe = async (feedId: string): Promise<{ absent: boolean }> => {
    const existing = feeds.get(feedId);
    if (existing?.active) {
      const changes = [...existing.route.held.values()].map((entry) => ({
        section: entry.section,
        key: entry.key,
        entry,
      }));
      if (changes.length || existing.route.snapshotApplied) {
        emit(scopedFeedPush(changes, existing.route.snapshotApplied ? { feedId, event: 'snapshot' } : undefined));
      }
      return { absent: false };
    }
    const watch: FeedWatch = {
      route: { held: new Map(), snapshotApplied: false },
      active: false,
      epoch: -1,
    };
    feeds.set(feedId, watch);
    existing?.wake?.();
    followFeeds();
    try {
      let client = await currentClient();
      while (feeds.get(feedId) === watch && client.status.state === 'reconnecting') {
        await new Promise<void>((resolve) => {
          watch.wake = resolve;
        });
        watch.wake = undefined;
        client = await currentClient();
      }
      if (feeds.get(feedId) !== watch) return { absent: false };
      const epoch = feedEpoch;
      watch.epoch = epoch;
      await rawCall(client, 'feed/subscribe', { feedId });
      if (feeds.get(feedId) !== watch) {
        if (!feeds.has(feedId)) cleanupReleased(client, feedId);
        return { absent: false };
      }
      watch.active = true;
      if (feedClient !== client || feedEpoch !== epoch) replay(feedId, watch);
      return { absent: false };
    } catch (error) {
      if (feeds.get(feedId) === watch) dropFeed(feedId, false);
      if (isAbsentFeed(error)) return { absent: true };
      throw error;
    }
  };

  const unsubscribe = async (feedId: string): Promise<void> => {
    const released = feeds.get(feedId);
    const client = feedClient;
    feeds.delete(feedId);
    released?.wake?.();
    stopIdle();
    if (!released) return;
    const changes = scopedRemovalsExcluding(released.route, otherRoutes(feedId));
    if (changes.length) emit({ kind: 'sections', changes });
    if (client?.status.state === 'ready') {
      await rawCall(client, 'feed/unsubscribe', { feedId }).catch(() => undefined);
    }
  };

  const heldEntries = (): DesktopSectionEntry[] => scopedHeldEntries([...feeds.values()].map((watch) => watch.route));

  return { subscribe, unsubscribe, heldEntries };
}

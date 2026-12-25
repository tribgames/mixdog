import { useCallback, useEffect, useRef, useState } from 'react';
import type { DesktopCapability, DesktopCapabilityRequest, DesktopCapabilityResult } from '../shared/contract';
import { readGlobalCapabilities } from './global-capability-reads';
import type { CommandSurface as CommandSurfaceName } from './slash-commands';
import { commandSurfaceCacheKey, commandSurfaceSessionId } from './command-surface-state';
import { record } from './record-utils';
import {
  beginSurfaceCacheRead,
  getStatsDataCache,
  isSurfaceCacheable,
  LOADERS,
  readSurfaceDataCache,
  refreshStatsDataCache,
  subscribeStatsDataCache,
  writeSurfaceDataCache,
  type SurfaceApi,
} from './command-surface-cache';

function cachedSurfaceData(
  surface: CommandSurfaceName,
  api: SurfaceApi,
  cacheable: boolean,
  cacheKey: string
): Record<string, unknown> | undefined {
  // Usage is re-read only while the dialog is open, so a turn since the last
  // read leaves the figures stale. Opening still paints them at once — a
  // moment-old number beats a placeholder — and the opening read replaces them.
  if (surface === 'stats') return getStatsDataCache(api, true);
  return cacheable ? readSurfaceDataCache(cacheKey) : undefined;
}

async function readSurfaceCapability(
  api: SurfaceApi,
  request: DesktopCapabilityRequest
): Promise<Pick<DesktopCapabilityResult, 'value'> & Partial<Pick<DesktopCapabilityResult, 'snapshot'>>> {
  if (
    !request.sessionId &&
    (request.capability === 'getUsageDashboard' ||
      request.capability === 'getUsageStats' ||
      request.capability === 'getQuotaHistory')
  ) {
    return {
      value: (
        await readGlobalCapabilities(api, [
          {
            capability: request.capability,
            args: request.args,
          },
        ])
      )[0],
    };
  }
  return api.invokeCapability(request);
}

const inspectionOf = (data: Record<string, unknown>): Record<string, unknown> =>
  record(record(data.contextStatus).inspection);

/** Adds what arrived behind the reading `shown` to its cache entry, unless that was cleared or holds another reading. */
function addToCachedReading(cacheKey: string, shown: Record<string, unknown>, late: Record<string, unknown>): void {
  const kept = readSurfaceDataCache(cacheKey);
  if (kept && inspectionOf(kept).revision === inspectionOf(shown).revision) {
    writeSurfaceDataCache(cacheKey, { ...kept, ...late });
  }
}

interface UseCommandSurfaceLifecycleOptions {
  surface: CommandSurfaceName;
  open?: boolean;
  api: SurfaceApi;
  snapshot?: unknown;
  sessionId?: string;
  /** Hold the opening read while the surface shows something that reads its
   *  own data (the usage dialog on subscription usage); it runs once released. */
  deferLoad?: boolean;
}

interface UseCommandSurfaceLifecycleResult {
  data: Record<string, unknown>;
  loading: boolean;
  refreshing: boolean;
  pending: string;
  error: string;
  sessionId: string;
  cacheKey: string;
  load: () => Promise<void>;
  run: (capability: DesktopCapability, args?: unknown[]) => Promise<unknown>;
  requestCapability: (capability: DesktopCapability, args?: unknown[]) => Promise<unknown>;
}

export function useCommandSurfaceLifecycle({
  surface,
  open = true,
  api,
  snapshot,
  sessionId: explicitSessionId = '',
  deferLoad = false,
}: UseCommandSurfaceLifecycleOptions): UseCommandSurfaceLifecycleResult {
  const loadSequence = useRef(0);
  const loadingSurface = useRef<CommandSurfaceName | null>(null);
  const sessionId = commandSurfaceSessionId(surface, explicitSessionId, snapshot);
  // Instant repaint on reopen: context payloads cache per session exactly like /usage, so the
  // dialog opens full-size with the last data while a silent refresh runs.
  const cacheKey = commandSurfaceCacheKey(surface, sessionId);
  // The desktop keeps statistics warm while this surface is closed. Scope the
  // snapshot to its API owner so another host cannot inherit its figures.
  const cacheable = isSurfaceCacheable(surface);
  const cachedSurface = cachedSurfaceData(surface, api, cacheable, cacheKey);
  const [data, setData] = useState<Record<string, unknown>>(() => cachedSurface ?? {});
  const [loading, setLoading] = useState(() => !cachedSurface);
  const [refreshing, setRefreshing] = useState(false);
  const [pending, setPending] = useState('');
  const [error, setError] = useState('');
  const [displayOwner, setDisplayOwner] = useState({ api, surface, open });
  if (displayOwner.api !== api || displayOwner.surface !== surface || displayOwner.open !== open) {
    setDisplayOwner({ api, surface, open });
    if (surface === 'stats') {
      // Reset before React commits the opening frame, not in an effect: the
      // retained dialog state may predate several background usage updates.
      setData(cachedSurface ?? {});
      setLoading(!cachedSurface);
      setRefreshing(false);
      setError('');
    }
  }

  const capabilityRequest = useCallback(
    (capability: DesktopCapability, args: unknown[] = []) => ({
      capability,
      args,
      ...(sessionId ? { sessionId } : {}),
    }),
    [sessionId]
  );

  const load = useCallback(async () => {
    if (loadingSurface.current === surface) return;
    const request = ++loadSequence.current;
    loadingSurface.current = surface;
    const cached = cachedSurfaceData(surface, api, cacheable, cacheKey);
    const cacheRead = cacheable && surface !== 'stats' ? beginSurfaceCacheRead(cacheKey) : null;
    if (cached) setData(cached);
    setLoading(!cached);
    setRefreshing(true);
    setError('');
    try {
      if (surface === 'stats') {
        const next = await refreshStatsDataCache(api);
        if (loadSequence.current === request) setData(next);
        return;
      }
      const capabilities = LOADERS[surface];
      const reads = capabilities.map((capability) => {
        const read = readSurfaceCapability(
          api,
          capabilityRequest(
            capability,
            surface === 'context' && capability === 'contextStatus' ? [{ inspect: true }] : []
          )
        );
        // The session-spend footer is secondary: a ledger failure leaves it
        // out instead of failing the context reading beside it.
        return capability === 'getSessionUsage' ? read.catch((): Awaited<typeof read> => ({ value: null })) : read;
      });
      // The ledger answers behind whatever else is queued on its worker, so the
      // spend never holds the reading back: it fills in when it arrives.
      const usageAt = capabilities.indexOf('getSessionUsage');
      const results = await Promise.all(reads.map((read, index) => (index === usageAt ? undefined : read)));
      if (loadSequence.current === request) {
        const next: Record<string, unknown> = {
          ...Object.fromEntries(
            capabilities.map((capability, index) => [
              capability,
              index === usageAt ? cached?.[capability] : results[index]?.value,
            ])
          ),
          ...(surface === 'context' ? { snapshot: results[0]?.snapshot ?? null } : {}),
        };
        if (cacheRead?.current()) writeSurfaceDataCache(cacheKey, next);
        setData(next);
        if (usageAt >= 0) {
          void reads[usageAt]?.then((usage) => {
            if (loadSequence.current !== request) return;
            addToCachedReading(cacheKey, next, { getSessionUsage: usage.value });
            setData((current) => ({ ...current, getSessionUsage: usage.value }));
          });
        }
        // The core answers this read once it has counted what `next` still estimates; without the answer the estimates stay.
        if (surface === 'context' && inspectionOf(next).counting === true) {
          void readSurfaceCapability(api, capabilityRequest('contextStatus', [{ inspect: true, whenCounted: true }]))
            .then(({ value }) => {
              const counted = { contextStatus: value };
              if (loadSequence.current !== request || inspectionOf(counted).revision !== inspectionOf(next).revision)
                return;
              addToCachedReading(cacheKey, next, counted);
              setData((current) => ({ ...current, ...counted }));
            })
            .catch(() => undefined);
        }
      }
    } catch (reason) {
      if (loadSequence.current === request) {
        if (surface === 'stats') setData(getStatsDataCache(api, true) ?? {});
        setError(reason instanceof Error ? reason.message : String(reason));
      }
    } finally {
      cacheRead?.release();
      if (loadSequence.current === request) {
        setLoading(false);
        setRefreshing(false);
        if (loadingSurface.current === surface) loadingSurface.current = null;
      }
    }
  }, [api, cacheKey, cacheable, capabilityRequest, surface]);

  useEffect(() => {
    if (surface !== 'stats' || !open) return undefined;
    return subscribeStatsDataCache(api, () => {
      setData(getStatsDataCache(api) ?? {});
      setLoading(false);
      setError('');
    });
  }, [api, open, surface]);

  useEffect(() => {
    if (open && !deferLoad) void load();
    else if (surface === 'stats') {
      setLoading(!getStatsDataCache(api, true));
      setRefreshing(false);
      setError('');
    }
    return () => {
      ++loadSequence.current;
      loadingSurface.current = null;
    };
  }, [api, deferLoad, load, open, surface]);

  // The context surface is the snapshot it opened with. Following live state
  // frames re-read the gauge dozens of times per streaming turn, which moved
  // the list under the reader and cut off the entry preview mid-read. Closing and reopening takes a new reading;
  // `load` itself fills in, once, the counts the core still had to make for this one.

  const run = useCallback(
    async (capability: DesktopCapability, args: unknown[] = []) => {
      if (pending) return undefined;
      setPending(capability);
      setError('');
      try {
        const result = await api.invokeCapability(capabilityRequest(capability, args));
        await load();
        return result.value;
      } catch (reason) {
        setError(reason instanceof Error ? reason.message : String(reason));
        return undefined;
      } finally {
        setPending('');
      }
    },
    [api, capabilityRequest, load, pending]
  );

  const requestCapability = useCallback(
    async (capability: DesktopCapability, args: unknown[] = []) => {
      const result = await readSurfaceCapability(api, capabilityRequest(capability, args));
      return result.value;
    },
    [api, capabilityRequest]
  );

  return {
    data,
    loading,
    refreshing,
    pending,
    error,
    sessionId,
    cacheKey,
    load,
    run,
    requestCapability,
  };
}

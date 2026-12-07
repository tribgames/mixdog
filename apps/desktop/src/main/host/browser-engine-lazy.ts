// Registers every browser-engine method synchronously so `host/claim` announces the full method table,
// while loading the browser-engine implementation only on the first engine request or notification.
import type { BrowserEngine, BrowserEngineOptions, BrowserEnginePorts } from './browser-engine';
import { ENGINE_NOTIFICATION_METHODS, ENGINE_REQUEST_METHODS } from './browser-engine/methods';
import type { HostConnection } from './connection';

interface LazyBrowserEngineOptions extends BrowserEngineOptions {
  /** Override for loading the engine module (tests). */
  loadEngineModule?: () => Promise<typeof import('./browser-engine')>;
}

export function serveLazyBrowserEngine(
  connection: HostConnection,
  ports: () => BrowserEnginePorts | Promise<BrowserEnginePorts>,
  options: LazyBrowserEngineOptions = {}
): { engineMode(): boolean } {
  let engine: { lane: BrowserEngine; base: BrowserEnginePorts['base'] } | null = null;
  let loadedEngineModule: typeof import('./browser-engine') | null = null;
  let modulePromise: Promise<typeof import('./browser-engine')> | null = null;
  let inFlight: Promise<BrowserEngine> | null = null;
  let notificationQueue: Promise<void> = Promise.resolve();
  let pendingNotifications = 0;
  let generation = 0;

  const loadModule = (): Promise<typeof import('./browser-engine')> => {
    if (loadedEngineModule) return Promise.resolve(loadedEngineModule);
    if (!modulePromise) {
      const loader = options.loadEngineModule ?? (() => import('./browser-engine'));
      modulePromise = loader().then(
        (mod) => {
          loadedEngineModule = mod;
          return mod;
        },
        (error) => {
          modulePromise = null;
          throw error;
        }
      );
    }
    return modulePromise;
  };

  const ensureEngine = async (prefetchedPorts?: Promise<BrowserEnginePorts>): Promise<BrowserEngine> => {
    const startGen = generation;
    const resolveOne = async (): Promise<BrowserEngine> => {
      const [{ createBrowserEngine }, next] = await Promise.all([loadModule(), prefetchedPorts ?? ports()]);
      if (generation !== startGen) throw new Error('Browser engine connection closed.');
      if (engine && engine.base !== next.base) {
        engine.lane.stop();
        engine = null;
      }
      engine ??= { lane: createBrowserEngine(connection, next, options), base: next.base };
      engine.lane.engage();
      return engine.lane;
    };
    const pending = (inFlight ? inFlight.then(resolveOne, resolveOne) : resolveOne()).finally(() => {
      if (inFlight === pending) inFlight = null;
    });
    inFlight = pending;
    return pending;
  };

  for (const method of ENGINE_REQUEST_METHODS) {
    connection.handleRequest(method, async (params, signal) => {
      const lane = await ensureEngine();
      const handler = lane.requests.get(method);
      if (!handler) throw new Error(`${method} is not served.`);
      return handler(params, signal);
    });
  }
  for (const method of ENGINE_NOTIFICATION_METHODS) {
    connection.handleNotification(method, (params) => {
      if (!inFlight && pendingNotifications === 0 && loadedEngineModule) {
        let maybePorts: BrowserEnginePorts | Promise<BrowserEnginePorts>;
        try {
          maybePorts = ports();
        } catch {
          return;
        }
        if (!(maybePorts instanceof Promise)) {
          if (engine && engine.base !== maybePorts.base) {
            engine.lane.stop();
            engine = null;
          }
          engine ??= {
            lane: loadedEngineModule.createBrowserEngine(connection, maybePorts, options),
            base: maybePorts.base,
          };
          engine.lane.engage();
          engine.lane.notifications.get(method)?.(params);
          return;
        }
        const pendingLane = ensureEngine(maybePorts);
        void pendingLane.catch(() => undefined);
        pendingNotifications += 1;
        notificationQueue = notificationQueue
          .then(async () => {
            const lane = await pendingLane;
            lane.notifications.get(method)?.(params);
          })
          .catch(() => undefined)
          .finally(() => {
            pendingNotifications -= 1;
          });
        return;
      }
      pendingNotifications += 1;
      notificationQueue = notificationQueue
        .then(async () => {
          const lane = await ensureEngine();
          lane.notifications.get(method)?.(params);
        })
        .catch(() => undefined)
        .finally(() => {
          pendingNotifications -= 1;
        });
    });
  }
  connection.onClose(() => {
    generation += 1;
    engine?.lane.stop();
    engine = null;
    inFlight = null;
  });

  return { engineMode: () => engine?.lane.engaged() ?? false };
}

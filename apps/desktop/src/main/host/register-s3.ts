import type { ComputerPresence } from '../computer/presence/mirror';
import type { ComputerControlSource, ComputerHostDeps } from './computer';
import { registerComputerCommand, type ComputerCommandHostSource } from './computer-command';
import { HOST_COMPUTER_HANDLER_METHODS } from './computer-constants';
import { bindComputerEnvironment } from './computer-environment';
import { registerComputerPermissions, type ComputerPermissionReads } from './computer-permissions';
import { registerComputerProcessFate, type ProcessFateSource } from './computer-process-fate';
import { type ComputerSwitch, registerComputerScopes } from './computer-scope';
import { coreDrivesComputer } from './computer-user-control';
import type { HostConnection } from './connection';

type EnvironmentSource = Parameters<typeof bindComputerEnvironment>[0];
type RequestHandler = Parameters<HostConnection['handleRequest']>[1];

export interface ComputerHostWiring {
  /** The presence mirror the `computer` section feeds: the arrow of app input is drawn through it, and it says who drives the computer. */
  mirror: Pick<ComputerPresence, 'backend' | 'snapshot' | 'pointerProgress'>;
  /** What `host/computer/pixels` captures with and how large its upload chunks are (the Electron capturers when absent). */
  pixels?: ComputerHostDeps['pixels'];
  /** The operating-system grants (`host/computer/permissions`). */
  permissions: ComputerPermissionReads;
  /** The desktop transitions (the screen locks, the machine suspends, a display changes) the core is told of while it drives the computer
   *  (`computer/userControl` takeover). Electron's `powerMonitor` and `screen` exist once the app is ready, so they are read then. */
  environment: {
    ready: Promise<unknown>;
    sources(): { power: EnvironmentSource; screen: EnvironmentSource };
    onError?: (error: unknown) => void;
  };
  /** The desktop's own computer host's screen reads (`host/computer/capture`, `displays`) while it runs, else null. */
  desktopHostScreen: ComputerControlSource;
  /** The same host's bridge answer (`host/computer/command`) while it runs, else null. */
  desktopHostCommand: ComputerCommandHostSource;
  /** The same host's reading of one process (`host/computer/processFate`) while it runs, else null. */
  desktopHostProcessFate: ProcessFateSource;
  /** Computer Use's switch: every handler commits its effects under the request's automation scope, which follows it, and
   *  `host/computer/revokeScopes` is always served (`computer-scope.ts`). */
  computerSwitch: ComputerSwitch;
  /** Hook run before the heavy `host/computer/*` handlers load on first call (e.g. configuring the foreground-lease library). */
  beforeLoad?: () => void | Promise<void>;
  /** Override for loading `./computer` (tests). */
  loadHandlersModule?: () => Promise<typeof import('./computer')>;
}

/** Registers the handlers and starts the environment reports once the app is ready; the returned function stops the reports (a
 *  connection's handlers end with it). */
export function registerComputerHost(connection: HostConnection, wiring: ComputerHostWiring): () => void {
  const { mirror, environment } = wiring;
  const scopes = registerComputerScopes(connection, wiring.computerSwitch);
  let loadedHandlers: Promise<Map<string, RequestHandler>> | null = null;
  const closers = new Set<() => void>();
  connection.onClose(() => {
    for (const close of [...closers]) close();
  });
  const ensureHandlers = (): Promise<Map<string, RequestHandler>> => {
    if (!loadedHandlers) {
      loadedHandlers = (async () => {
        await wiring.beforeLoad?.();
        const { registerComputerHandlers } = await (wiring.loadHandlersModule
          ? wiring.loadHandlersModule()
          : import('./computer'));
        const handlers = new Map<string, RequestHandler>();
        const registeredClosers: Array<() => void> = [];
        const virtual: HostConnection = {
          request: (method, params) => connection.request(method, params),
          notify: (method, params) => connection.notify(method, params),
          sendBinary: (frame) => connection.sendBinary(frame),
          handleRequest: (method, handler) => void handlers.set(method, handler),
          handleNotification: (method, handler) => connection.handleNotification(method, handler),
          servedMethods: () => [...handlers.keys()],
          onClose: (listener) => void registeredClosers.push(listener),
        };
        registerComputerHandlers(virtual, wiring.desktopHostScreen, {
          appInput: {
            // The arrow follows the native physical point. A click is the phase the mirror paints as one; the other actions are its own words.
            showCursor: (sessionId, x, y, action) =>
              mirror.pointerProgress(sessionId, {
                x,
                y,
                held: false,
                mode: 'background',
                phase: action === 'click' ? 'release' : action,
              }),
          },
          pixels: wiring.pixels,
          scopes,
        });
        for (const listener of registeredClosers) closers.add(listener);
        return handlers;
      })().catch((error) => {
        loadedHandlers = null;
        throw error;
      });
    }
    return loadedHandlers;
  };
  for (const method of HOST_COMPUTER_HANDLER_METHODS) {
    connection.handleRequest(method, async (params, signal) => {
      const handlers = await ensureHandlers();
      const handler = handlers.get(method);
      if (!handler) throw new Error(`${method} is not served.`);
      return handler(params, signal);
    });
  }
  registerComputerPermissions(connection, wiring.permissions);
  registerComputerCommand(connection, wiring.desktopHostCommand, scopes);
  registerComputerProcessFate(connection, wiring.desktopHostProcessFate);
  let stopped = false;
  let unbind: () => void = () => undefined;
  void environment.ready.then(() => {
    if (stopped) return;
    const { power, screen } = environment.sources();
    unbind = bindComputerEnvironment(
      power,
      screen,
      (method, params) => connection.request(method, params),
      () => coreDrivesComputer(mirror),
      environment.onError
    );
  });
  return () => {
    stopped = true;
    unbind();
  };
}

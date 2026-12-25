import type { BrowserWindow } from 'electron';
import { CONVERSATION_IMPORT_PROGRESS_EVENT, DESKTOP_IPC, type DesktopUpdaterState } from '../shared/contract';
import { registerDesktopNoticeSink } from '../shared/core-src/runtime/shared/desktop-notice-host.mjs';
import type { DesktopService } from './desktop-service-contract';
import type { IpcHandle as Handle } from './ipc';

export interface DesktopUpdater {
  getState(): DesktopUpdaterState;
  subscribe(listener: (state: DesktopUpdaterState) => void): () => void;
  check(): Promise<DesktopUpdaterState>;
  install(confirmed?: boolean): Promise<void>;
}

interface DesktopStateBridgeOptions {
  window: BrowserWindow;
  host: DesktopService;
  handle: Handle;
  updater?: DesktopUpdater;
  /** The only events the window is told, when it is not told all. */
  pushes?: ReadonlySet<string>;
}

/** Window events still carried by the host preload. */
export class DesktopStateBridge {
  private readonly unsubscribeUpdater: () => void;
  private readonly unsubscribeDesktopEvents: () => void;
  private readonly unregisterNotices: () => void;
  private disposed = false;

  constructor({ window, host, handle, updater, pushes }: DesktopStateBridgeOptions) {
    const told = (channel: string): boolean => pushes?.has(channel) ?? true;
    const send = (channel: string, value: unknown): boolean => {
      if (window.isDestroyed() || window.webContents.isDestroyed()) return false;
      window.webContents.send(channel, value);
      return true;
    };
    handle(DESKTOP_IPC.getUpdaterState, () => updater?.getState() ?? { status: 'disabled' });
    handle(
      DESKTOP_IPC.checkForDesktopUpdate,
      () => updater?.check() ?? Promise.resolve({ status: 'disabled' } as const)
    );
    handle(DESKTOP_IPC.showDesktopUpdate, async (_event, confirmed) => {
      const current = updater?.getState() ?? ({ status: 'disabled' } as const);
      if (current.status !== 'ready' || !updater) return current;
      await updater.install(confirmed === true);
      return updater.getState();
    });
    this.unsubscribeUpdater =
      (told(DESKTOP_IPC.updaterState) && updater?.subscribe((state) => send(DESKTOP_IPC.updaterState, state))) ||
      (() => {});
    // Other desktop feeds reach direct windows on their own core connection; import progress still uses the host preload.
    this.unsubscribeDesktopEvents =
      (told(DESKTOP_IPC.conversationImportProgress) &&
        host.subscribeDesktopEvents?.(({ name, value }) => {
          if (name === CONVERSATION_IMPORT_PROGRESS_EVENT) send(DESKTOP_IPC.conversationImportProgress, value);
        })) ||
      (() => {});
    // The service's notices (held by its client until a window listens) and
    // this process's own (its secure storage).
    if (!told(DESKTOP_IPC.desktopNotice)) {
      this.unregisterNotices = () => {};
      return;
    }
    const unsubscribeServiceNotices =
      host.subscribeDesktopNotices?.((notice) => send(DESKTOP_IPC.desktopNotice, notice)) ?? (() => {});
    const unregisterOwnNotices = registerDesktopNoticeSink((notice) => send(DESKTOP_IPC.desktopNotice, notice));
    this.unregisterNotices = () => {
      unsubscribeServiceNotices();
      unregisterOwnNotices();
    };
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.unsubscribeUpdater();
    this.unsubscribeDesktopEvents();
    this.unregisterNotices();
  }
}

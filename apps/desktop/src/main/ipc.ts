import type {
  App,
  BrowserWindow,
  Dialog,
  IpcMain,
  IpcMainEvent,
  IpcMainInvokeEvent,
  Shell,
} from 'electron';

import { DESKTOP_IPC } from '../shared/contract';
import { ipcErrorEnvelope } from '../shared/coded-error';
import { translateNativeUi } from './native-ui';
import type { DesktopService } from './desktop-service-contract';
import type { DesktopSettingsStore } from './settings-store';
import type { BrowserIpcHost, BrowserTakeoverIpcHost } from './ipc-browser';
import type { ProtocolConnection } from './protocol/connection';
import type { ComputerIpcHost } from './ipc-computer';
import { registerPaneLayoutIpc } from './ipc-pane-layout';
import { registerRendererCacheIpc, type RendererCaches } from './ipc-renderer-cache';
import { type LocalStorageRescue, registerLocalStorageRescueIpc } from './local-storage-rescue';
import type { PaneLayoutFile } from './pane-layout-file';
import { coreErrorForWindow } from './protocol/core-error';
import { clientFailureText } from './protocol/client-failure-text';
import { ClientFailure } from '../../../../packages/protocol-client/src/index.ts';
import type { DesktopComputerInputAccess } from '../shared/contract-computer';
import { registerSessionIpc } from './ipc-sessions';
import type { RemoteHostWindows } from './remote-host-windows';
import type { VisualizeIpcHost } from './ipc-visualize';
import { DesktopStateBridge, type DesktopUpdater } from './ipc-state-bridge';
import { registerWindowSettingsIpc } from './ipc-window-settings';
import type { PcQuotaHost } from './ipc-host-extras';
import { createAllowAllActionsConfirm } from './developer-risk-confirm';
import { registerHostExtrasIpc } from './ipc-host-extras';
import { CORE_PORT_OPEN_CHANNEL, CORE_PORT_RETRY_CHANNEL, type CorePortRelay, type CoreSlot } from './core-port/relay';
import { raiseDesktopWindow } from './notification-window';
import { createSignInFocus } from './sign-in-focus';
import { createCoreFileGrants } from './core-file-grants';
import { registerScreenSessions } from './screen-sessions';
import { registerRendererProbeIpc } from './renderer-probe';
import type { ConnectionKind } from './connections/contract';
import { connectionFeatureGate } from './connections/feature-gates';
import { requiredAttachmentFile } from './ipc-validation';
import { LAZY_IPC_CHANNELS } from './ipc-lazy-channels';
import { LocalAccessDeniedError } from './local-access-denied';

/** The ipcMain surface one window's registration uses: Electron's ipcMain or
 *  that window's connection-router scope (connections/ipc-router). */
export interface DesktopIpcMain {
  handle: IpcMain['handle'];
  removeHandler: IpcMain['removeHandler'];
  on(channel: string, listener: (event: IpcMainEvent, ...args: any[]) => void): unknown;
  removeListener(channel: string, listener: (event: IpcMainEvent, ...args: any[]) => void): unknown;
}

/** A sender-guarded `ipcMain.handle`, shared by every handler family. */
export type IpcHandle = (channel: string, listener: (event: IpcMainInvokeEvent, ...args: unknown[]) => unknown) => void;

interface DesktopIpcDependencies {
  app: Pick<App, 'quit'> & Partial<Pick<App, 'getPath' | 'getLocale'>>;
  translateUi?: (key: string) => string;
  ipcMain: DesktopIpcMain;
  dialog: Pick<Dialog, 'showOpenDialog'> & Partial<Pick<Dialog, 'showSaveDialog'>>;
  shell: Pick<Shell, 'openPath' | 'openExternal' | 'showItemInFolder' | 'trashItem'>;
  settingsStore?: Pick<DesktopSettingsStore, 'readZoom' | 'updateZoom'>;
  /** Settings → Notifications: play the notification sound at the saved volume. */
  previewNotificationSound?: () => Promise<string>;
  /** Browser Use pane: local profile import without renderer-visible secrets. */
  browserHost?: BrowserIpcHost;
  /** The pages open browser takeovers hand over (this PC's window only). */
  browserTakeovers?: BrowserTakeoverIpcHost;
  /** Resolves an in-app browser approval dialog. */
  decideBrowserApproval?: (
    sender: Electron.WebContents,
    id: unknown,
    decision: unknown,
    reason: unknown
  ) => void | Promise<void>;
  /** Extensions → Computer Use: OS readiness reads and one-press fixes. */
  computer?: ComputerIpcHost;
  /** Agent `visualize` tabs (this PC's window only). */
  visualize?: VisualizeIpcHost;
  /** Settings → Connection / command surface: connect to another PC. */
  remoteHosts?: RemoteHostWindows;
  updater?: DesktopUpdater;
  /** The kind of daemon connection `host` is: a server (`ssh`) window refuses
   *  every feature that acts on this PC (see connections/feature-gates). */
  connectionKind?: ConnectionKind;
  /** The window's connection id (a server window's: the id of this PC's link to the server, which its downloads go through). */
  serverId?: string;
  /** This PC's own daemon, for a server window: the sign-ins a server's model
   *  calls run on are this PC's, so their quota reads are answered here. */
  pcHost?: PcQuotaHost;
  /** This window's pane layout file in the profile (see pane-layout-file.ts). */
  paneLayoutFile?: PaneLayoutFile;
  /** This window's large caches (see ipc-renderer-cache.ts). */
  rendererCaches?: RendererCaches;
  /** This window's Local Storage rescue (see local-storage-rescue.ts). */
  localStorageRescue?: LocalStorageRescue;
  /** The connection's protocol link: pushed sections and detail calls for the renderer. */
  protocol?: ProtocolConnection | null;
  /** This PC's own core connection (what reads this computer, e.g. its installed fonts); the window's own when absent. */
  pcCore?: ProtocolConnection | null;
  prepareConfirmedAllowAllActions?: () => (() => Promise<unknown>) | undefined;
  /** The events a separate window is told (main/separate/rights.ts); every one when absent. */
  pushes?: ReadonlySet<string>;
  /** Hands the window its own MessagePort to its core (and, for a server window, to this PC's): the renderer's direct lane. */
  corePort?: Pick<CorePortRelay, 'open' | 'retryLaunch'>;
}

function createSenderGuardedHandle(
  window: BrowserWindow,
  ipcMain: DesktopIpcMain,
  connectionKind: ConnectionKind,
  nativeT: (key: string) => string
): IpcHandle {
  const assertSender = (event: IpcMainInvokeEvent): void => {
    if (event.sender !== window.webContents || event.senderFrame !== window.webContents.mainFrame) {
      throw new Error('IPC call rejected.');
    }
  };
  return (channel, listener) => {
    ipcMain.handle(channel, (event, ...args) => {
      assertSender(event);
      const refused = connectionFeatureGate(connectionKind, channel);
      if (refused) throw refused;
      // Custom Error properties do not survive Electron's invoke, so a
      // refusal with a structured code is returned as an envelope the
      // preload turns back into an Error with that code.
      // A client-library failure crosses as its message alone, so its sentence is made here, when it leaves for the window
      // (main/protocol/client-failure-text.ts); main's own logs keep its kind.
      const refusal = (error: unknown): unknown => {
        const envelope = ipcErrorEnvelope(error);
        if (envelope) return envelope;
        const sentence = error instanceof ClientFailure ? clientFailureText(error.detail, nativeT) : undefined;
        if (sentence === undefined) throw error;
        throw new Error(sentence, { cause: error });
      };
      // The listener still starts in this tick: handlers' call order matters.
      try {
        const result = listener(event, ...args);
        return result instanceof Promise ? result.catch(refusal) : result;
      } catch (error) {
        return refusal(error);
      }
    });
  };
}

type IpcListener = Parameters<IpcHandle>[1];

/** Registers a handler family's channels now, behind the window's sender guard and in this order, and loads the family's
 *  module on the first request to any of them; `load` registers the family on the handle it is given. Requests that
 *  arrive while it loads run in their order once it has; later ones start in their own tick, as an eager handler would. */
export function lazyIpcFamily<T>(
  handle: IpcHandle,
  channels: readonly string[],
  load: (register: IpcHandle) => Promise<T>
): { loaded(): Promise<T> | null } {
  const listeners = new Map<string, IpcListener>();
  let loading: Promise<T> | null = null;
  const ensure = (): Promise<T> => {
    loading ??= load((channel, listener) => void listeners.set(channel, listener)).catch((error: unknown) => {
      loading = null;
      throw error;
    });
    return loading;
  };
  for (const channel of channels) {
    handle(channel, (event, ...args) => {
      const listener = listeners.get(channel);
      if (listener) return listener(event, ...args);
      return ensure().then(() => {
        const loaded = listeners.get(channel);
        if (!loaded) throw new Error(`No handler registered for '${channel}'`);
        return loaded(event, ...args);
      });
    });
  }
  return { loaded: () => loading };
}

interface WindowFileAccessOptions {
  window: BrowserWindow;
  host: DesktopService;
  app: DesktopIpcDependencies['app'];
  connectionKind: ConnectionKind;
  serverId: string | undefined;
  core: ProtocolConnection | null | undefined;
  protocol: ProtocolConnection | null | undefined;
  invokeDesktopOperation: <T>(method: string, args: unknown[]) => Promise<T>;
}

interface ServerWindowFiles {
  files: ReturnType<typeof import('./server-file-access').createServerFiles>;
  /** The server connection's one upload coordinator: this window's file uploads and its attachment staging draw on the same
   *  allowance as every other window of that server (it is found from the connection, so no window owns it). */
  uploads: ReturnType<typeof import('./server-upload-coordinator').serverUploadCoordinatorFor> | null;
  uploadBytes: typeof import('./server-file-access').uploadServerBytes;
  releaseUploads(owner: object): void;
}

function createWindowFileAccess({
  window,
  host,
  app,
  connectionKind,
  serverId,
  core,
  protocol,
  invokeDesktopOperation,
}: WindowFileAccessOptions) {
  // This PC's one-file grants (picked, dropped, linked files) are kept and redeemed by the core.
  const selectedFiles = createCoreFileGrants(invokeDesktopOperation);
  // A server window's files live on the server: its one-file grants name
  // server paths (agent output links, uploads) and its bytes travel over the
  // window's own connection. This PC's selected-file grants never apply there.
  // Only a server window loads the server file access, as it is made.
  const downloadsDir = () => (typeof app.getPath === 'function' ? app.getPath('downloads') : '');
  const server: Promise<ServerWindowFiles> | null =
    connectionKind === 'ssh'
      ? Promise.all([import('./server-file-access'), import('./server-upload-coordinator')]).then(
          ([access, coordinator]) => {
            const uploads = protocol ? coordinator.serverUploadCoordinatorFor(protocol) : null;
            return {
              files: access.createServerFiles({
                invoke: invokeDesktopOperation,
                core: access.serverCoreInvoke(core),
                serverId: serverId ?? '',
                listProjects: () => host.listProjects(),
                session: () => window.webContents.session,
                downloadsDir,
              }),
              uploads,
              uploadBytes: access.uploadServerBytes,
              releaseUploads: (owner) => uploads?.releaseOwner(owner),
            };
          }
        )
      : null;
  // A load that failed fails the requests that need it; nothing waits on it otherwise.
  server?.catch(() => undefined);
  const grantedFile = async (accessToken: unknown, projectPath: unknown, relPath: unknown) =>
    server
      ? (await server).files.grants.requireGrant(accessToken, projectPath, relPath)
      : selectedFiles.requireGrant(accessToken, projectPath, relPath);
  // A chat link opens wherever it is, so main hands back the file's folder as
  // its root instead of a one-off grant. The picker and drop keep their grants.
  const describeLocalPaths = async (value: unknown, _sessionId?: unknown, options?: unknown) => {
    if (server) return (await server).files.grants.describe(value);
    const { chatLink, allowNetwork } = (options ?? {}) as { chatLink?: unknown; allowNetwork?: unknown };
    // Windows offers the user's sign-in to a server it stats a file on: only the user's own open goes there.
    if (
      chatLink === true &&
      allowNetwork !== true &&
      Array.isArray(value) &&
      value.some((path) => typeof path === 'string' && /^\s*[\\/]{2}/.test(path))
    ) {
      throw new LocalAccessDeniedError('A link to a server opens only when you click it.');
    }
    return selectedFiles.describe(value, chatLink !== true);
  };
  const stagingOwner = {};
  const stageAttachment = server
    ? async (dataUrl: unknown, name: unknown) => {
        const { files, uploads, uploadBytes } = await server;
        if (!uploads) throw new Error('The server connection is not available.');
        const file = requiredAttachmentFile(dataUrl, name);
        const uploaded = await uploadBytes(
          uploads,
          stagingOwner,
          file.bytes,
          `${file.baseName}.${file.extension}`,
          'transcript'
        );
        return files.grants.entry(uploaded.absolutePath, uploaded);
      }
    : undefined;
  return {
    server,
    grantedFile,
    describeLocalPaths,
    stageAttachment,
    stagingOwner,
  };
}

export function registerDesktopIpc(
  window: BrowserWindow,
  host: DesktopService,
  {
    app,
    translateUi,
    ipcMain,
    dialog,
    shell,
    settingsStore,
    previewNotificationSound,
    browserHost,
    browserTakeovers,
    decideBrowserApproval,
    updater,
    computer,
    remoteHosts,
    visualize,
    connectionKind = 'local',
    serverId,
    pcHost,
    paneLayoutFile,
    rendererCaches,
    localStorageRescue,
    protocol,
    pcCore,
    prepareConfirmedAllowAllActions,
    corePort,
    pushes,
  }: DesktopIpcDependencies
): () => void {
  const nativeT = translateUi || ((key: string) => translateNativeUi(app.getLocale?.() || 'en', key));
  // This PC's core: what reads or writes this computer (a saved file, an attachment, a chat link, the input-access rule) is answered by it.
  const localCore = pcCore ?? protocol ?? null;
  const handle = createSenderGuardedHandle(window, ipcMain, connectionKind, nativeT);
  const invokeDesktopOperation = <T>(method: string, args: unknown[]): Promise<T> =>
    host.invokeDesktopOperation(method, args) as Promise<T>;
  const files = createWindowFileAccess({
    window,
    host,
    app,
    connectionKind,
    serverId,
    core: pcCore ?? protocol,
    protocol,
    invokeDesktopOperation,
  });
  const { server, grantedFile, describeLocalPaths, stageAttachment } = files;

  lazyIpcFamily(handle, LAZY_IPC_CHANNELS.fileDialogs, async (register) =>
    (await import('./ipc-file-dialogs')).registerFileDialogIpc({
      window,
      connectionKind,
      dialog,
      handle: register,
      invokeDesktopOperation,
      nativeT,
      describeLocalPaths,
      core: localCore,
    })
  );
  lazyIpcFamily(handle, LAZY_IPC_CHANNELS.projects, async (register) =>
    (await import('./ipc-projects')).registerProjectIpc({ handle: register, host, shell, core: localCore })
  );
  handle(DESKTOP_IPC.requestLinuxInputAccess, async () => {
    if (!localCore) throw new Error('The core connection is not available.');
    try {
      // `desktop/computer/inputAccess/request`: the core installs the /dev/uinput rule once (one polkit prompt) and answers the outcome.
      return (await localCore.call('desktop/computer/inputAccess/request', {})) as DesktopComputerInputAccess;
    } catch (error) {
      throw coreErrorForWindow(error);
    }
  });
  const projectFiles = lazyIpcFamily(
    handle,
    server ? [...LAZY_IPC_CHANNELS.projectFiles, ...LAZY_IPC_CHANNELS.serverFiles] : LAZY_IPC_CHANNELS.projectFiles,
    async (register) => {
      const [{ registerProjectFileIpc }, loaded] = await Promise.all([import('./ipc-project-files'), server]);
      return registerProjectFileIpc({
        handle: register,
        host,
        invokeDesktopOperation,
        shell,
        grantedFile,
        server: loaded?.files ?? null,
        uploads: loaded?.uploads ?? null,
      });
    }
  );
  registerSessionIpc({ handle, remoteHosts, core: protocol });
  lazyIpcFamily(handle, LAZY_IPC_CHANNELS.browser, async (register) =>
    (await import('./ipc-browser')).registerBrowserIpc({
      handle: register,
      browserHost,
      browserTakeovers,
      decideApproval: decideBrowserApproval,
    })
  );
  lazyIpcFamily(handle, LAZY_IPC_CHANNELS.computer, async (register) =>
    (await import('./ipc-computer')).registerComputerIpc({ handle: register, shell, computer, invokeDesktopOperation })
  );
  lazyIpcFamily(handle, LAZY_IPC_CHANNELS.visualize, async (register) =>
    (await import('./ipc-visualize')).registerVisualizeIpc({ handle: register, shell, visualize })
  );
  const confirmAllowAllActions = createAllowAllActionsConfirm({ window, nativeT });
  const disposeWindowSettingsIpc = registerWindowSettingsIpc({
    window,
    app,
    handle,
    invokeDesktopOperation,
    settingsStore,
    previewNotificationSound,
  });
  const disposeHostExtrasIpc = registerHostExtrasIpc({
    handle,
    removeHandler: (channel) => ipcMain.removeHandler(channel),
    host,
    pcHost: connectionKind === 'local' ? undefined : pcHost,
    confirmAllowAllActions,
    prepareConfirmedAllowAllActions,
    signInFocus: connectionKind === 'local' ? createSignInFocus({ activate: () => raiseDesktopWindow(window) }) : null,
  });

  const stateBridge = new DesktopStateBridge({ window, host, handle, updater, pushes });
  // The renderer's direct lane: `window.mixdogCorePort.open({slot})` (preload/core-port.ts) asks for the port.
  if (corePort) {
    handle(CORE_PORT_OPEN_CHANNEL, (event, options) => {
      const slot: CoreSlot = (options as { slot?: unknown } | null | undefined)?.slot === 'pc' ? 'pc' : 'primary';
      return corePort.open(event.sender as unknown as Parameters<CorePortRelay['open']>[0], slot);
    });
    handle(CORE_PORT_RETRY_CHANNEL, () => corePort.retryLaunch());
  }
  // Renderer perf lines ride a fire-and-forget event channel (no invoke).
  const onPerfLog = (_event: Electron.IpcMainEvent, line: unknown): void => {
    (host as { perfLog?: (line: string) => void }).perfLog?.(String(line ?? ''));
  };
  ipcMain.on(DESKTOP_IPC.perfLog, onPerfLog);
  const disposeRendererProbe = registerRendererProbeIpc({ window, ipcMain, handle });
  // What this window paints, for the completion-notification rule.
  const disposeScreenSessions = registerScreenSessions(window, ipcMain);
  const disposePaneLayoutIpc = registerPaneLayoutIpc({ window, ipcMain, file: paneLayoutFile });
  const disposeRendererCacheIpc = registerRendererCacheIpc({ window, ipcMain, caches: rendererCaches });
  const disposeLocalStorageRescueIpc = registerLocalStorageRescueIpc({ window, ipcMain, rescue: localStorageRescue });
  lazyIpcFamily(handle, LAZY_IPC_CHANNELS.sourceControl, async (register) =>
    (await import('./ipc-source-control')).registerSourceControlIpc({
      app,
      handle: register,
      shell,
      grantedFile,
      describeLocalPaths,
      stageAttachment,
      core: localCore,
    })
  );
  const eventChannels = new Set<string>([
    DESKTOP_IPC.sessionsChanged,
    DESKTOP_IPC.agentPoolChanged,
    DESKTOP_IPC.updaterState,
    DESKTOP_IPC.perfLog,
    DESKTOP_IPC.rendererProbeLog,
    DESKTOP_IPC.reportScreenSessions,
    DESKTOP_IPC.rendererDiagnostic,
    DESKTOP_IPC.readPaneLayoutFile,
    DESKTOP_IPC.writePaneLayoutFile,
    DESKTOP_IPC.readRendererCache,
    DESKTOP_IPC.writeRendererCache,
    DESKTOP_IPC.localStorageLost,
    DESKTOP_IPC.takeLocalStorageRescue,
    DESKTOP_IPC.localStorageRestored,
    DESKTOP_IPC.termWrite,
    DESKTOP_IPC.termResize,
    DESKTOP_IPC.termAcknowledge,
    DESKTOP_IPC.termData,
    DESKTOP_IPC.termSizeOwner,
    DESKTOP_IPC.termActivityChanged,
    DESKTOP_IPC.termFocus,
    DESKTOP_IPC.lspDiagnostics,
    DESKTOP_IPC.lspStatus,
    DESKTOP_IPC.remoteClientClaim,
    DESKTOP_IPC.remoteAccessSettingsChanged,
    DESKTOP_IPC.conversationImportProgress,
  ]);
  const channels = Object.values(DESKTOP_IPC).filter((channel) => !eventChannels.has(channel));
  let removed = false;

  return () => {
    if (removed) return;
    removed = true;
    stateBridge.dispose();
    // Only what was loaded has anything to let go of: the server's files, then the window's uploads, then its staging.
    void Promise.allSettled([server, projectFiles.loaded()]).then(([loaded, disposeProjectFiles]) => {
      const serverFiles = loaded.status === 'fulfilled' ? loaded.value : null;
      void serverFiles?.files.dispose();
      if (disposeProjectFiles.status === 'fulfilled') disposeProjectFiles.value?.();
      serverFiles?.releaseUploads(files.stagingOwner);
    });
    disposeHostExtrasIpc();
    disposeWindowSettingsIpc();
    ipcMain.removeListener(DESKTOP_IPC.perfLog, onPerfLog);
    disposeRendererProbe();
    disposeScreenSessions();
    disposePaneLayoutIpc();
    disposeRendererCacheIpc();
    disposeLocalStorageRescueIpc();
    for (const channel of channels) ipcMain.removeHandler(channel);
    if (corePort) {
      ipcMain.removeHandler(CORE_PORT_OPEN_CHANNEL);
      ipcMain.removeHandler(CORE_PORT_RETRY_CHANNEL);
    }
  };
}

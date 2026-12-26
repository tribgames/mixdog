// The HOST half of the desktop bridge: Electron and OS methods the renderer reaches through the preload
// (window.mixdogDesktopHost). Built from the preload's own deps so it can be exercised without Electron.
import type { IpcRenderer, WebUtils } from 'electron';

import { DESKTOP_IPC, type DesktopCapabilityReadRequest, type DesktopCapabilityRequest } from '../shared/contract';
import type { DesktopBrowserTakeoverState } from '../shared/contract-browser';
import type { DesktopHostApi } from '../shared/desktop-api-split';
import { DESKTOP_PET_IPC, desktopPetAppLayout } from '../shared/desktop-pet';
import { type DesktopNotice, readDesktopNotice } from '../shared/desktop-notice';
import type { createBrowserTextureBridge } from './browser-texture';
import { createHeldChannel } from './held-ipc';
import { createRendererProbeBridge } from './renderer-probe';

export interface HostApiDeps {
  invokeIpc<T>(channel: string, ...args: unknown[]): Promise<T>;
  subscribeIpc<Args extends unknown[]>(channel: string, listener: (...args: Args) => void): () => void;
  ipcRenderer: IpcRenderer;
  webUtils: WebUtils;
  /** The GPU-texture methods stay in the isolated preload: it builds them (browser-texture.ts) and hands them in. */
  browserTexture: ReturnType<typeof createBrowserTextureBridge>;
}

export function createHostApi({
  invokeIpc,
  subscribeIpc,
  ipcRenderer,
  webUtils,
  browserTexture,
}: HostApiDeps): DesktopHostApi {
  // A one-way report the renderer does not wait on: a failed send leaves the receiver on what it last had (a pet or
  // overlay keeps its last state, a diagnostic is lost, the window's show falls back to its timeout, the announcement
  // is retried next launch).
  const sendQuietly = (channel: string, ...args: unknown[]): void => {
    try {
      ipcRenderer.send(channel, ...args);
    } catch {
      /* see above */
    }
  };
  // Listening starts with the preload, not with the renderer's first effect: a
  // click that reveals a window still loading must not be lost to that gap.
  const notificationOpenSessions = createHeldChannel<string>();
  ipcRenderer.on(DESKTOP_IPC.notificationOpenSession, (_event, sessionId: string) =>
    notificationOpenSessions.push(sessionId)
  );
  const sessionLinkOpens = createHeldChannel<string>();
  ipcRenderer.on(DESKTOP_IPC.sessionLinkOpen, (_event, sessionId: string) => sessionLinkOpens.push(sessionId));
  // A quit asks before its teardown: the answer waits for the renderer's
  // editor-backup flush, and is immediate while no editor ever registered one.
  let editorBackupFlush: (() => Promise<void>) | null = null;
  ipcRenderer.on(DESKTOP_IPC.flushEditorBackups, (_event, request: unknown) => {
    void Promise.resolve()
      .then(() => editorBackupFlush?.())
      .catch(() => undefined)
      .then(() => sendQuietly(DESKTOP_IPC.editorBackupsFlushed, request));
  });
  // Each notice is raised once, so every one sent before the toast region
  // subscribes is held for it by key, and holding ends once it mounts or unloads.
  const heldNotices = new Map<string, DesktopNotice>();
  let holdNotices = true;
  const noticeListeners = new Set<(notice: DesktopNotice) => void>();
  const dropHeldNotices = (): void => {
    holdNotices = false;
    heldNotices.clear();
  };
  if (typeof window !== 'undefined' && typeof window.addEventListener === 'function') {
    window.addEventListener('pagehide', dropHeldNotices, { once: true });
    window.addEventListener('unload', dropHeldNotices, { once: true });
  }
  ipcRenderer.on(DESKTOP_IPC.desktopNotice, (_event, value: unknown) => {
    const notice = readDesktopNotice(value);
    if (!notice) return;
    if (noticeListeners.size === 0) {
      if (holdNotices) {
        heldNotices.delete(notice.key);
        heldNotices.set(notice.key, notice);
      }
      return;
    }
    for (const listener of [...noticeListeners]) listener(notice);
  });
  // Each session's open sign-in as last told, so a card that mounts later, or
  // again, starts from where its page stands.
  const takeoverStates = new Map<string, DesktopBrowserTakeoverState>();
  const takeoverListeners = new Set<(state: DesktopBrowserTakeoverState) => void>();
  ipcRenderer.on(DESKTOP_IPC.browserTakeoverState, (_event, state: DesktopBrowserTakeoverState) => {
    takeoverStates.set(state.sessionId, state);
    for (const listener of [...takeoverListeners]) listener(state);
  });

  return {
    // This app's own host always takes per-route Auto reasoning.
    routeAutoEffort: true,
    chooseProject: () => invokeIpc(DESKTOP_IPC.chooseProject),
    chooseFile: (defaultPath) => invokeIpc(DESKTOP_IPC.chooseFile, defaultPath),
    chooseConversationImportFile: () => invokeIpc(DESKTOP_IPC.chooseConversationImportFile),
    subscribeConversationImportProgress: (listener) => subscribeIpc(DESKTOP_IPC.conversationImportProgress, listener),
    chooseFiles: (defaultPath) => invokeIpc(DESKTOP_IPC.chooseFiles, defaultPath),
    openProjectInExplorer: (projectPath) => invokeIpc(DESKTOP_IPC.openProjectInExplorer, projectPath),
    openMediaAsset: (assetId) => invokeIpc(DESKTOP_IPC.openMediaAsset, assetId),
    openMediaFolder: (assetId) => invokeIpc(DESKTOP_IPC.openMediaFolder, assetId),
    openExternal: (url) => invokeIpc(DESKTOP_IPC.openExternal, url),
    openLocalFileLink: (projectPath, href, confirmedPath) =>
      invokeIpc(DESKTOP_IPC.openLocalFileLink, projectPath, href, confirmedPath),
    // The preview is a `mixdog-media://preview/<token>` URL the main process serves by range, so a large video plays
    // without being read whole; a server window's file is streamed from its server there.
    previewProjectFile: (projectPath, relPath, accessToken) =>
      invokeIpc(DESKTOP_IPC.previewProjectFile, projectPath, relPath, accessToken),
    previewConvertedDocument: (projectPath, relPath, accessToken) =>
      invokeIpc(DESKTOP_IPC.previewDocumentFile, projectPath, relPath, accessToken),
    localPageUrl: (projectPath, relPath, accessToken) =>
      invokeIpc(DESKTOP_IPC.localPageUrl, projectPath, relPath, accessToken),
    requestLinuxInputAccess: () => invokeIpc(DESKTOP_IPC.requestLinuxInputAccess),
    computerReadiness: () => invokeIpc(DESKTOP_IPC.computerReadiness),
    approvePcAccess: () => invokeIpc(DESKTOP_IPC.approvePcAccess),
    openComputerPermissionSettings: (pane) => invokeIpc(DESKTOP_IPC.openComputerPermissionSettings, pane),
    // File.path was removed in modern Electron; webUtils resolves native drops.
    folderPathForFile: (file) => {
      try {
        return webUtils.getPathForFile(file);
      } catch {
        return '';
      }
    },
    resolveLocalPaths: (paths, sessionId, options) =>
      invokeIpc(DESKTOP_IPC.resolveLocalPaths, paths, sessionId, options),
    listServerDirectories: (path, includeHidden) =>
      invokeIpc(DESKTOP_IPC.listServerDirectories, path, includeHidden === true),
    serverUploadBegin: (name, size, scope) => invokeIpc(DESKTOP_IPC.serverUploadBegin, name, size, scope),
    serverUploadChunk: (uploadId, offset, bytes) => invokeIpc(DESKTOP_IPC.serverUploadChunk, uploadId, offset, bytes),
    serverUploadCommit: (uploadId) => invokeIpc(DESKTOP_IPC.serverUploadCommit, uploadId),
    serverUploadAbort: (uploadId) => invokeIpc(DESKTOP_IPC.serverUploadAbort, uploadId),
    serverDownloadBegin: (projectPath, relPath, accessToken) =>
      invokeIpc(DESKTOP_IPC.serverDownloadBegin, projectPath, relPath, accessToken),
    serverDownloadStep: (downloadId) => invokeIpc(DESKTOP_IPC.serverDownloadStep, downloadId),
    serverDownloadFinish: (downloadId) => invokeIpc(DESKTOP_IPC.serverDownloadFinish, downloadId),
    serverDownloadAbort: (downloadId) => invokeIpc(DESKTOP_IPC.serverDownloadAbort, downloadId),
    openServerDownload: (path, confirmedPath, alwaysConfirm) =>
      invokeIpc(DESKTOP_IPC.openServerDownload, path, confirmedPath, alwaysConfirm),
    serverTrashInfo: (projectPath) => invokeIpc(DESKTOP_IPC.serverTrashInfo, projectPath),
    subscribeDesktopNotices: (listener) => {
      holdNotices = false;
      noticeListeners.add(listener);
      const queued = [...heldNotices.values()];
      heldNotices.clear();
      for (const notice of queued) listener(notice);
      return () => {
        noticeListeners.delete(listener);
      };
    },
    renameRemoteHost: (id, name) => invokeIpc(DESKTOP_IPC.renameRemoteHost, id, name),
    listRemoteHosts: () => invokeIpc(DESKTOP_IPC.listRemoteHosts),
    connectRemoteHostByCode: (code) => invokeIpc(DESKTOP_IPC.connectRemoteHostByCode, code),
    subscribeShowConnectionSettings: (listener) => subscribeIpc(DESKTOP_IPC.showConnectionSettings, () => listener()),
    openRemoteHost: (id) => invokeIpc(DESKTOP_IPC.openRemoteHost, id),
    forgetRemoteHost: (id) => invokeIpc(DESKTOP_IPC.forgetRemoteHost, id),
    closeConnectionWindow: () => invokeIpc(DESKTOP_IPC.connectionCloseWindow),
    openConnectionSettings: () => invokeIpc(DESKTOP_IPC.connectionOpenSettings),
    subscribeHostListsChanged: (listener) => subscribeIpc(DESKTOP_IPC.hostListsChanged, () => listener()),
    // A failed report leaves a completion on screen still announced.
    reportScreenSessions: (sessionIds, coveredSessionIds) =>
      sendQuietly(DESKTOP_IPC.reportScreenSessions, sessionIds, coveredSessionIds),
    // The desktop pet (main/desktop-pet-window.ts), on this window's own channels.
    getDesktopPetConfig: () => invokeIpc(DESKTOP_PET_IPC.getConfig),
    setDesktopPetEnabled: (enabled) => invokeIpc(DESKTOP_PET_IPC.setEnabled, enabled === true),
    setDesktopPetOption: (name, value) => invokeIpc(DESKTOP_PET_IPC.setOption, String(name), value === true),
    setDesktopPetScale: (scale) => invokeIpc(DESKTOP_PET_IPC.setScale, Number(scale)),
    resetDesktopPetPosition: () => invokeIpc(DESKTOP_PET_IPC.resetPosition),
    subscribeDesktopPetConfig: (listener) => subscribeIpc(DESKTOP_PET_IPC.config, listener),
    subscribeDesktopPetOpenSettings: (listener) => subscribeIpc(DESKTOP_PET_IPC.openSettings, () => listener()),
    subscribeDesktopPetAppLayout: (listener) =>
      subscribeIpc(DESKTOP_PET_IPC.appLayout, (layout: unknown) => listener(desktopPetAppLayout(layout))),
    publishDesktopPet: (state) => sendQuietly(DESKTOP_PET_IPC.publish, state),
    publishDesktopPetComposer: (rect) => sendQuietly(DESKTOP_PET_IPC.composer, rect),
    publishDesktopPetTheme: (theme) => sendQuietly(DESKTOP_PET_IPC.theme, theme),
    publishDesktopPetLayers: (layers) => sendQuietly(DESKTOP_PET_IPC.layers, layers),
    publishDesktopPetAvailable: (available) => sendQuietly(DESKTOP_PET_IPC.available, available === true),
    rendererProbe: createRendererProbeBridge(ipcRenderer),
    rendererDiagnostic: (diagnostic) => sendQuietly(DESKTOP_IPC.rendererDiagnostic, diagnostic),
    rendererReady: () => sendQuietly(DESKTOP_IPC.rendererReady),
    acknowledgeWhatsNew: (version) => sendQuietly(DESKTOP_IPC.acknowledgeWhatsNew, version),
    readPaneLayoutFile: () => ipcRenderer.sendSync(DESKTOP_IPC.readPaneLayoutFile),
    writePaneLayoutFile: (layout) => ipcRenderer.send(DESKTOP_IPC.writePaneLayoutFile, layout),
    readRendererCache: (name) => ipcRenderer.sendSync(DESKTOP_IPC.readRendererCache, name),
    writeRendererCache: (name, text) => ipcRenderer.send(DESKTOP_IPC.writeRendererCache, name, text),
    revealFile: (cwd, path, accessToken) => invokeIpc(DESKTOP_IPC.revealFile, cwd, path, accessToken),
    openFilePath: (cwd, path, accessToken, confirmedPath, alwaysConfirm) =>
      invokeIpc(DESKTOP_IPC.openFilePath, cwd, path, accessToken, confirmedPath, alwaysConfirm),
    openAttachmentImage: (dataUrl, name) => invokeIpc(DESKTOP_IPC.openAttachmentImage, dataUrl, name),
    readAttachmentThumbnail: (attachmentRef) => invokeIpc(DESKTOP_IPC.readAttachmentThumbnail, attachmentRef),
    openAttachmentFile: (dataUrl, name, confirmedPath, alwaysConfirm) =>
      invokeIpc(DESKTOP_IPC.openAttachmentFile, dataUrl, name, confirmedPath, alwaysConfirm),
    stageAttachmentFile: (dataUrl, name) => invokeIpc(DESKTOP_IPC.stageAttachmentFile, dataUrl, name),
    saveFileAs: (source, suggestedName) => invokeIpc(DESKTOP_IPC.saveFileAs, source, suggestedName),
    getUpdaterState: () => invokeIpc(DESKTOP_IPC.getUpdaterState),
    subscribeUpdaterState: (listener) => subscribeIpc(DESKTOP_IPC.updaterState, listener),
    checkForDesktopUpdate: () => invokeIpc(DESKTOP_IPC.checkForDesktopUpdate),
    showDesktopUpdate: (confirmed) => invokeIpc(DESKTOP_IPC.showDesktopUpdate, confirmed === true),
    previewNotificationSound: () => invokeIpc(DESKTOP_IPC.previewNotificationSound),
    getZoomFactor: () => invokeIpc(DESKTOP_IPC.getZoomFactor),
    setZoomFactor: (factor) => invokeIpc(DESKTOP_IPC.setZoomFactor, factor),
    applyTitleBarTheme: (theme, systemPreference) =>
      invokeIpc(DESKTOP_IPC.applyTitleBarTheme, theme, systemPreference === true),
    setTitleBarDim: (dim) => invokeIpc(DESKTOP_IPC.setTitleBarDim, dim),
    onZoomFactorChanged: (listener) => subscribeIpc(DESKTOP_IPC.zoomFactorChanged, listener),
    onNotificationOpenSession: (listener) => notificationOpenSessions.subscribe(listener),
    onSessionLinkOpen: (listener) => sessionLinkOpens.subscribe(listener),
    onBrowserOpenRequested: (listener) => subscribeIpc(DESKTOP_IPC.browserOpenRequested, listener),
    onVisualizeChanged: (listener) => subscribeIpc(DESKTOP_IPC.visualizeChanged, listener),
    visualizeState: () => invokeIpc(DESKTOP_IPC.visualizeState),
    visualizeCommand: (command) => invokeIpc(DESKTOP_IPC.visualizeCommand, command),
    visualizePaneText: (sessionId, tabId, index) => invokeIpc(DESKTOP_IPC.visualizePaneText, sessionId, tabId, index),
    visualizeOpenFile: (sessionId, tabId, index, confirmedPath) =>
      invokeIpc(DESKTOP_IPC.visualizeOpenFile, sessionId, tabId, index, confirmedPath),
    visualizeFeedbackAttach: (sessionId, tabId) => invokeIpc(DESKTOP_IPC.visualizeFeedbackAttach, sessionId, tabId),
    visualizeCaptureRect: (rect) => invokeIpc(DESKTOP_IPC.visualizeCaptureRect, rect),
    visualizeSounding: () => invokeIpc(DESKTOP_IPC.visualizeSounding),
    visualizeConsumeGesture: (target) => invokeIpc(DESKTOP_IPC.visualizeConsumeGesture, target),
    visualizePanelSize: (size) => invokeIpc(DESKTOP_IPC.visualizePanelSize, size),
    onBrowserSessionReleased: (listener) => subscribeIpc(DESKTOP_IPC.browserSessionReleased, listener),
    browserSetActiveGuest: (sessionId, webContentsId, active, pixels, pane) =>
      invokeIpc(DESKTOP_IPC.browserSetActiveGuest, sessionId, webContentsId, active, pixels, pane),
    browserPanelShown: (sessionId, shown, pane) => invokeIpc(DESKTOP_IPC.browserPanelShown, sessionId, shown, pane),
    browserReleasePage: (pageId) => invokeIpc(DESKTOP_IPC.browserReleasePage, pageId),
    browserPageControl: (sessionId, input) => invokeIpc(DESKTOP_IPC.browserPageControl, sessionId, input),
    browserPageMetadata: (sessionId) => invokeIpc(DESKTOP_IPC.browserPageMetadata, sessionId),
    browserPresentNative: (sessionId, rect, placement) =>
      invokeIpc(DESKTOP_IPC.browserPresentNative, sessionId, rect, placement),
    browserLeaveFullscreen: (sessionId) => invokeIpc(DESKTOP_IPC.browserLeaveFullscreen, sessionId),
    browserConfigureGuestViewport: (sessionId, webContentsId, config) =>
      invokeIpc(DESKTOP_IPC.browserConfigureGuestViewport, sessionId, webContentsId, config),
    onBrowserGuestViewportChanged: (listener) => subscribeIpc(DESKTOP_IPC.browserGuestViewportChanged, listener),
    onBrowserRemoteViewerChanged: (listener) => subscribeIpc(DESKTOP_IPC.browserRemoteViewerChanged, listener),
    onBrowserFullscreenChanged: (listener) => subscribeIpc(DESKTOP_IPC.browserFullscreenChanged, listener),
    onBrowserPageDrag: (listener) => subscribeIpc(DESKTOP_IPC.browserPageDrag, listener),
    onBrowserPageKey: (listener) => subscribeIpc(DESKTOP_IPC.browserPageKey, listener),
    onBrowserApproval: (listener) => subscribeIpc(DESKTOP_IPC.browserApproval, listener),
    browserApprovalDecide: (id, decision, reason) => invokeIpc(DESKTOP_IPC.browserApprovalDecide, id, decision, reason),
    browserProfileImportSources: () => invokeIpc(DESKTOP_IPC.browserProfileImportSources),
    browserProfileImportStart: (request) => invokeIpc(DESKTOP_IPC.browserProfileImportStart, request),
    onBrowserProfileImportProgress: (listener) => subscribeIpc(DESKTOP_IPC.browserProfileImportProgress, listener),
    browserCookieAutoImportStatus: () => invokeIpc(DESKTOP_IPC.browserCookieAutoImportStatus),
    browserCookieAutoImportConfigure: (request) => invokeIpc(DESKTOP_IPC.browserCookieAutoImportConfigure, request),
    browserCookieAutoImportForgetKey: () => invokeIpc(DESKTOP_IPC.browserCookieAutoImportForgetKey),
    browserHistorySearch: (query) => invokeIpc(DESKTOP_IPC.browserHistorySearch, query),
    browserCredentialSuggestions: (sessionId) => invokeIpc(DESKTOP_IPC.browserCredentialSuggestions, sessionId),
    browserCredentialFill: (sessionId, credentialId, fillId) =>
      invokeIpc(DESKTOP_IPC.browserCredentialFill, sessionId, credentialId, fillId),
    browserSignedInSites: () => invokeIpc(DESKTOP_IPC.browserSignedInSites),
    browserSignOutSite: (site) => invokeIpc(DESKTOP_IPC.browserSignOutSite, site),
    browserClearSignIns: () => invokeIpc(DESKTOP_IPC.browserClearSignIns),
    browserVaultLogins: () => invokeIpc(DESKTOP_IPC.browserVaultLogins),
    browserVaultSave: (input) => invokeIpc(DESKTOP_IPC.browserVaultSave, input),
    browserVaultDelete: (id) => invokeIpc(DESKTOP_IPC.browserVaultDelete, id),
    browserLinkedSignIns: () => invokeIpc(DESKTOP_IPC.browserLinkedSignIns),
    browserLinkedSignInDelete: (id) => invokeIpc(DESKTOP_IPC.browserLinkedSignInDelete, id),
    browserTakeoverOpen: (sessionId, id) => invokeIpc(DESKTOP_IPC.browserTakeoverOpen, sessionId, id),
    onBrowserTakeoverState: (listener) => {
      takeoverListeners.add(listener);
      for (const state of [...takeoverStates.values()]) listener(state);
      return () => {
        takeoverListeners.delete(listener);
      };
    },
    browserPageIdentity: (url, options) => invokeIpc(DESKTOP_IPC.browserPageIdentity, url, options?.preview === true),
    onBrowserPageIdentityChanged: (listener) => subscribeIpc(DESKTOP_IPC.browserPageIdentityChanged, listener),
    // Byte lane for gallery media: a plain URL the DOM fetches itself (cached
    // by Chromium, range-able for video), never an IPC base64 payload.
    mediaUrl: (assetId, variant) =>
      `mixdog-media://asset/${encodeURIComponent(assetId)}?variant=${encodeURIComponent(variant || 'original')}`,
    quit: () => invokeIpc(DESKTOP_IPC.quit),
    // Keep perf instrumentation entirely off the production renderer hot path.
    // Renderer call sites use optional chaining, so omitting the bridge prevents
    // them from scheduling measurements that the daemon would only discard.
    ...(process.env.MIXDOG_DESKTOP_PERF === '1'
      ? {
          perfLog: (line: string) => {
            try {
              ipcRenderer.send(DESKTOP_IPC.perfLog, String(line));
            } catch {
              /* diagnostics only */
            }
          },
        }
      : {}),
    ...browserTexture,
    enableAllowAllActions: () => invokeIpc(DESKTOP_IPC.enableAllowAllActions),
    observeSignIn: (capability, args, value) => {
      void invokeIpc(DESKTOP_IPC.observeSignIn, { capability, args }, value).catch(() => {});
    },
    invokePcQuotaCapability: (request: DesktopCapabilityRequest) => invokeIpc(DESKTOP_IPC.pcQuotaInvoke, request),
    readPcQuotaCapabilities: (requests: DesktopCapabilityReadRequest[]) => invokeIpc(DESKTOP_IPC.pcQuotaRead, requests),
    onEditorBackupFlush: (flush) => {
      editorBackupFlush = flush;
      return () => {
        if (editorBackupFlush === flush) editorBackupFlush = null;
      };
    },
  };
}

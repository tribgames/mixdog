// What the page of a separate window may ask of main and is told by it, by the kind of part it shows. Its core connection
// is its own (core-port/relay.ts); a channel that is not named here has no handler in that window.
import { DESKTOP_IPC } from '../../shared/contract-ipc';
import type { SeparateKind } from '../../shared/separate-window';
import { CORE_PORT_OPEN_CHANNEL, CORE_PORT_RETRY_CHANNEL } from '../core-port/relay';
import type { DesktopIpcMain } from '../ipc';

export interface SeparateRights {
  /** The channels answered (`ipcMain.handle`). */
  channels: ReadonlySet<string>;
  /** The events main sends the window. */
  pushes: ReadonlySet<string>;
  /** Chromium permissions (permission-policy.ts). */
  permissions: ReadonlySet<string>;
}

const FRAME = [
  CORE_PORT_OPEN_CHANNEL,
  CORE_PORT_RETRY_CHANNEL,
  DESKTOP_IPC.applyTitleBarTheme,
  DESKTOP_IPC.setTitleBarDim,
  DESKTOP_IPC.rendererProbeEnabled,
  DESKTOP_IPC.openExternal,
];

/** Files a content names: open, show in the file manager, save a copy. */
const FILES = [
  DESKTOP_IPC.resolveLocalPaths,
  DESKTOP_IPC.openLocalFileLink,
  DESKTOP_IPC.openProjectInExplorer,
  DESKTOP_IPC.revealFile,
  DESKTOP_IPC.openFilePath,
  DESKTOP_IPC.saveFileAs,
];

const PREVIEWS = [
  DESKTOP_IPC.localPageUrl,
  DESKTOP_IPC.previewProjectFile,
  DESKTOP_IPC.previewDocumentFile,
  DESKTOP_IPC.openMediaAsset,
  DESKTOP_IPC.openMediaFolder,
];

const PICKERS = [DESKTOP_IPC.chooseProject, DESKTOP_IPC.chooseFile, DESKTOP_IPC.chooseFiles];

const ATTACHMENTS = [
  DESKTOP_IPC.openAttachmentImage,
  DESKTOP_IPC.openAttachmentFile,
  DESKTOP_IPC.stageAttachmentFile,
  DESKTOP_IPC.readAttachmentThumbnail,
];

const rights = (
  channels: readonly string[],
  pushes: readonly string[] = [],
  permissions: readonly string[] = []
): SeparateRights => ({
  channels: new Set([...FRAME, ...channels]),
  pushes: new Set(pushes),
  permissions: new Set(['clipboard-sanitized-write', ...permissions]),
});

/** A window with all of these in it. */
const together = (...all: readonly SeparateRights[]): SeparateRights => ({
  channels: new Set(all.flatMap(({ channels }) => [...channels])),
  pushes: new Set(all.flatMap(({ pushes }) => [...pushes])),
  permissions: new Set(all.flatMap(({ permissions }) => [...permissions])),
});

const TERMINAL = rights(FILES);

const VISUALIZE = rights(
  [
    ...FILES,
    ...PREVIEWS,
    DESKTOP_IPC.visualizeState,
    DESKTOP_IPC.visualizeCommand,
    DESKTOP_IPC.visualizePaneText,
    DESKTOP_IPC.visualizeOpenFile,
    DESKTOP_IPC.visualizePanelSize,
    DESKTOP_IPC.visualizeFeedbackAttach,
    DESKTOP_IPC.visualizeCaptureRect,
    DESKTOP_IPC.visualizeConsumeGesture,
  ],
  [DESKTOP_IPC.visualizeChanged],
  ['fullscreen']
);

const BROWSER = rights(
  [
    DESKTOP_IPC.browserPageFrame,
    DESKTOP_IPC.browserPageControl,
    DESKTOP_IPC.browserPageMetadata,
    DESKTOP_IPC.browserPresentNative,
    DESKTOP_IPC.browserSetActiveGuest,
    DESKTOP_IPC.browserPanelShown,
    DESKTOP_IPC.browserReleasePage,
    DESKTOP_IPC.browserConfigureGuestViewport,
    DESKTOP_IPC.browserApprovalDecide,
    DESKTOP_IPC.browserProfileImportSources,
    DESKTOP_IPC.browserProfileImportStart,
    DESKTOP_IPC.browserCookieAutoImportStatus,
    DESKTOP_IPC.browserHistorySearch,
    DESKTOP_IPC.browserCredentialSuggestions,
    DESKTOP_IPC.browserCredentialFill,
    DESKTOP_IPC.browserTakeoverOpen,
    DESKTOP_IPC.browserPageIdentity,
  ],
  [
    DESKTOP_IPC.browserOpenRequested,
    DESKTOP_IPC.browserSessionReleased,
    DESKTOP_IPC.browserGuestViewportChanged,
    DESKTOP_IPC.browserRemoteViewerChanged,
    DESKTOP_IPC.browserFullscreenChanged,
    DESKTOP_IPC.browserApproval,
    DESKTOP_IPC.browserProfileImportProgress,
    DESKTOP_IPC.browserTakeoverState,
    DESKTOP_IPC.browserPageIdentityChanged,
  ],
  ['fullscreen']
);

export const SEPARATE_RIGHTS: Record<SeparateKind, SeparateRights> = {
  settings: rights(
    [
      ...FILES,
      ...PICKERS,
      DESKTOP_IPC.chooseConversationImportFile,
      DESKTOP_IPC.requestLinuxInputAccess,
      DESKTOP_IPC.computerReadiness,
      DESKTOP_IPC.approvePcAccess,
      DESKTOP_IPC.openComputerPermissionSettings,
      DESKTOP_IPC.previewNotificationSound,
      DESKTOP_IPC.getZoomFactor,
      DESKTOP_IPC.setZoomFactor,
      DESKTOP_IPC.getUpdaterState,
      DESKTOP_IPC.checkForDesktopUpdate,
      DESKTOP_IPC.showDesktopUpdate,
      DESKTOP_IPC.listRemoteHosts,
      DESKTOP_IPC.connectRemoteHostByCode,
      DESKTOP_IPC.renameRemoteHost,
      DESKTOP_IPC.openRemoteHost,
      DESKTOP_IPC.forgetRemoteHost,
      DESKTOP_IPC.browserProfileImportSources,
      DESKTOP_IPC.browserProfileImportStart,
      DESKTOP_IPC.browserCookieAutoImportStatus,
      DESKTOP_IPC.browserCookieAutoImportConfigure,
      DESKTOP_IPC.browserCookieAutoImportForgetKey,
      DESKTOP_IPC.browserSignedInSites,
      DESKTOP_IPC.browserSignOutSite,
      DESKTOP_IPC.browserClearSignIns,
      DESKTOP_IPC.browserVaultLogins,
      DESKTOP_IPC.browserVaultSave,
      DESKTOP_IPC.browserVaultDelete,
      DESKTOP_IPC.browserLinkedSignIns,
      DESKTOP_IPC.browserLinkedSignInDelete,
      DESKTOP_IPC.browserPageIdentity,
      DESKTOP_IPC.enableAllowAllActions,
      DESKTOP_IPC.observeSignIn,
      DESKTOP_IPC.pcQuotaInvoke,
      DESKTOP_IPC.pcQuotaRead,
    ],
    [
      DESKTOP_IPC.updaterState,
      DESKTOP_IPC.conversationImportProgress,
      DESKTOP_IPC.hostListsChanged,
      DESKTOP_IPC.browserProfileImportProgress,
    ],
    // The microphone test of voice input.
    ['media']
  ),
  terminal: TERMINAL,
  visualize: VISUALIZE,
  browser: BROWSER,
  studio: rights([...FILES, ...PREVIEWS, ...PICKERS, ...ATTACHMENTS], [], ['fullscreen']),
  // Its panels stand in it.
  conversation: together(
    TERMINAL,
    VISUALIZE,
    BROWSER,
    rights(
      [
        ...FILES,
        ...PREVIEWS,
        ...PICKERS,
        ...ATTACHMENTS,
        DESKTOP_IPC.observeSignIn,
        DESKTOP_IPC.pcQuotaInvoke,
        DESKTOP_IPC.pcQuotaRead,
      ],
      [],
      ['media']
    )
  ),
};

/** The window's own handler table, without the channels its part has no right to. Its listeners stay: a page blocks on
 *  some of them (`sendSync`), and each answers a window that was given nothing with nothing. */
export function limitedIpcMain(scope: DesktopIpcMain, { channels }: SeparateRights): DesktopIpcMain {
  return {
    handle: (channel, listener) => {
      if (channels.has(channel)) scope.handle(channel, listener);
    },
    removeHandler: (channel) => scope.removeHandler(channel),
    on: (channel, listener) => scope.on(channel, listener),
    removeListener: (channel, listener) => scope.removeListener(channel, listener),
  };
}

import type { ShellPromptAction, ShellPromptReplyResponse } from '../../../../packages/protocol/src/index.ts';
import type { GithubRequest, GithubResult } from './core-src/runtime/github/contract.mjs';
import type { FileDownloadApi } from './file-downloads';
import type { SeparateWindowsApi } from './separate-window';
import type { DesktopNotice } from './desktop-notice';
import type { ShownOnce } from './shown-once';
import type { DesktopSectionsApi } from './contract-sections';
import type { DesktopRendererProbeApi } from './renderer-probe';
import type { RendererCacheName } from './renderer-cache';
import type { ProjectRecoveryRequest, ProjectRecoveryResponse } from './project-recovery';
import type { FileLaunchConfirmation, LocalLinkOpened } from './local-files';
import type { DesktopFeedbackInput, DesktopFeedbackReceipt } from './contract-feedback';
import type {
  DesktopComputerInputAccess,
  DesktopComputerPermissionPane,
  DesktopComputerReadiness,
  DesktopPcAccessApproval,
} from './contract-computer';
import type {
  DesktopAbortOptions,
  DesktopAgentPoolRow,
  DesktopInheritOptions,
  DesktopInheritResult,
  DesktopSessionContentMatch,
  DesktopModelCatalogOptions,
  DesktopModelOption,
  DesktopModelSelection,
  DesktopNewTaskDraft,
  DesktopTurnTakeover,
  DesktopTurnTakeoverReceipt,
  DesktopNewTaskSubmitResult,
  DesktopPromptContent,
  DesktopSessionStateUpdate,
  DesktopSubmitOptions,
  DesktopTranscriptHistoryPage,
  DesktopTranscriptHistoryRequest,
  DesktopTranscriptMove,
  DesktopRewindTarget,
  DesktopUndoPreview,
  DesktopUndoRequest,
  DesktopUndoResult,
  DesktopUpdaterState,
  SessionSnapshot,
  DesktopStreamPosition,
  DesktopThreadRepairResult,
  ToolApprovalDecision,
} from './contract-session';
import type {
  DesktopCapabilityReadRequest,
  DesktopCapabilityReadResult,
  DesktopCapabilityRequest,
  DesktopCapabilityResult,
} from './contract-capabilities';
import type { BrowserPermissionPolicy } from './browser-permission-policy';
import type { BrowserPageDrag } from './browser-drag';
import type { BrowserPageKey } from './browser-page-key';
import type { OverPagePlace } from './browser-over-page';
import type { DesktopSettingKey, DesktopSettings, SessionRetentionSettingKey } from './contract-settings';
import type {
  DesktopPetAppLayout,
  DesktopPetComposer,
  DesktopPetConfig,
  DesktopPetLayers,
  DesktopPetOption,
  DesktopPetState,
  DesktopPetTheme,
} from './desktop-pet';
import type { ConversationImportJob } from './contract-import';
import type {
  ConversationNotificationOverride,
  ConversationNotificationSetting,
  NotificationPreferencesPatch,
  NotificationPreferencesState,
  NotificationTarget,
} from './contract-notifications';
import type { ActivityRailLayout, ActivityRailState, ActivityRailWrite } from './activity-rail-layout';
import type { ProviderModelsChange } from './provider-models';
import type { ReplyStyle } from './reply-style';
import type { SettingsChange } from './settings-changed';
import type { SetupOpenRequest } from './setup-open-request';
import type { OrchestrationModeChange } from './orchestration-mode';
import type { HostDisplayPreferences } from './host-display-preferences';
import type { TerminalSizeOwnerEvent } from './terminal-size-owner';
import type { TerminalActivityEvent } from './terminal-activity';
import type { DesktopTerminalRunRequest } from './terminal-command';
import type {
  DesktopVisualizeEvent,
  DesktopVisualizeTabCommand,
  LocalPageSource,
  VisualizeCommandResult,
  VisualizeInlineContent,
  VisualizePaneSource,
  VisualizePaneText,
  VisualizeRemoteExport,
  VisualizeSessionState,
} from './visualize';
import type {
  DesktopSshAskpass,
  DesktopSshCleanupProgress,
  DesktopSshCleanupRequest,
  DesktopSshLogView,
  DesktopSshServerLog,
  DesktopSshCleanupResult,
  DesktopSshForgetResult,
  DesktopSshConfigHost,
  DesktopSshConnectRequest,
  DesktopSshConnectResult,
  DesktopSshHost,
  DesktopSshHostSettings,
  DesktopSshInspection,
  DesktopSshProgress,
  DesktopSshServerLoginFlow,
  DesktopSshServerLogins,
} from './contract-ssh';
import type {
  DesktopConnectionLinkView,
  DesktopConnectionNotice,
  DesktopServerRestoreProgress,
} from './contract-connection-link';
import type { DesktopPortForward, DesktopServerPortsView } from './contract-server-ports';
import type {
  DesktopBrowserCredentialFillResult,
  DesktopBrowserCredentialSuggestion,
  DesktopBrowserSignedInSite,
  DesktopLinkedSignIn,
  DesktopVaultLogin,
  DesktopVaultLoginInput,
  DesktopBrowserTakeoverOpenResult,
  DesktopBrowserTakeoverState,
  DesktopBrowserGuestViewportChange,
  DesktopBrowserHistoryEntry,
  DesktopBrowserImportProgress,
  DesktopBrowserImportRequest,
  DesktopBrowserImportResult,
  DesktopBrowserImportSource,
  DesktopCookieAutoImportRequest,
  DesktopCookieAutoImportStatus,
  DesktopBrowserOpenRequest,
  DesktopBrowserPageControl,
  DesktopBrowserPageFrame,
  DesktopBrowserPageIdentity,
  DesktopBrowserPageResample,
  DesktopBrowserRemoteViewerChange,
  DesktopBrowserFullscreenChange,
  DesktopBrowserTabControlResult,
  DesktopBrowserViewportConfig,
  DesktopRemoteBrowserControl,
  DesktopRemoteBrowserStreamFrame,
  DesktopRemoteBrowserStreamOptions,
  DesktopRemoteBrowserTab,
} from './contract-browser';
import type {
  DesktopGitBranch,
  DesktopGitCliStatus,
  DesktopGitCommitDetails,
  DesktopGitGlobalConfig,
  DesktopGitGlobalConfigKey,
  DesktopGitIgnoreScope,
  DesktopGitLogEntry,
  DesktopGitRequestContext,
  DesktopGitReview,
  DesktopGitReviewDiffRequest,
  DesktopGitReviewDiffs,
  DesktopGitReviewSource,
  DesktopGitStashEntry,
  DesktopGitStatus,
  DesktopGitStatusOptions,
  DesktopGithubCliAccount,
  DesktopGithubCliLoginFlow,
  DesktopGithubCliStatus,
  DesktopLibreOfficeStatus,
  DesktopPullRequestCategory,
  DesktopPullRequestCreateInput,
  DesktopPullRequestDetail,
  DesktopPullRequestEntry,
} from './contract-git';
import type {
  DesktopBootContext,
  DesktopConnectionIdentity,
  DesktopDirEntry,
  DesktopDocumentPreviewPages,
  DesktopEditorBackup,
  DesktopEditorSettings,
  DesktopLocalFileData,
  DesktopLocalPathEntry,
  DesktopLspDiagnosticEvent,
  DesktopLspDocumentInput,
  DesktopLspRequestInput,
  DesktopLspRequestResult,
  DesktopLspServerState,
  DesktopLspStatusEvent,
  DesktopProjectSummary,
  DesktopRemoteAccessInfo,
  DesktopRemoteAccessSettings,
  DesktopRemoteClientClaim,
  DesktopRemoteConnectionState,
  DesktopRemoteHost,
  DesktopRemotePairCode,
  DesktopRemotePairCodeUnsupported,
  DesktopRendererDiagnostic,
  DesktopSessionRecord,
  DesktopSessionSummary,
  DesktopTextFileEncoding,
  DesktopWorkspaceTextReplaceResult,
  DesktopWorkspaceTextSearchOptions,
  DesktopWorkspaceTextSearchResult,
  DesktopWorkspaceTextWrite,
} from './contract-workspace';

export * from './contract-ipc';
export * from './contract-feedback';
export * from './contract-session';
export * from './contract-capabilities';
export * from './contract-settings';
export * from './activity-rail-layout';
export * from './activity-rail-pins';
export * from './provider-models';
export * from './settings-changed';
export * from './orchestration-mode';
export * from './contract-browser';
export * from './contract-git';
export * from './contract-computer';
export * from './contract-workspace';
export * from './contract-worktree';
export * from './contract-network-proxy';
export * from './contract-import';
export * from './contract-ssh';
export * from './contract-connection-link';
export * from './contract-notifications';

export type { GithubRequest, GithubResult } from './core-src/runtime/github/contract.mjs';

/** What a Stop of a background shell job answers. `stopped`: the job was
 *  cancelled. `unconfirmed`: the kill was sent, the processes are not yet
 *  confirmed gone. `finished`: the job had already ended, so there was nothing
 *  to stop (the host reports its terminal state on the row). */
export interface DesktopShellStopResult {
  stopped: boolean;
  unconfirmed?: boolean;
  finished?: boolean;
  error?: string;
}

/** One incremental chunk of a background shell job's visible combined output. */
export interface DesktopShellJobOutput {
  found: boolean;
  running: boolean;
  status: string;
  exitCode?: number | null;
  text: string;
  offset: number;
  nextOffset: number;
  truncated: boolean;
  error?: string;
}

/** One entry of an agent's own memory pool: `id` and `indexRevision` address
 *  it for a delete (the pool's list version; a stale one is refused). */
export interface DesktopAgentMemoryEntry {
  id: number;
  indexRevision: string;
  summary: string;
}

/** A preview a paired device must download whole before it shows: its bytes as they arrive, and the user's stop. */
export interface PreviewDownloadOptions {
  onProgress?(received: number, total: number): void;
  /** The download starts over at the first byte: the file changed since the bytes so far were read. */
  onRestart?(): void;
  signal?: AbortSignal;
  /** Kept by the preview across its loads of one file: a download a lost connection cut short goes on from its bytes so far. */
  resume?: object;
  /** A visualize pane's file itself (`VisualizePaneSource.file`), to be saved on this device, instead of what shows it. */
  asFile?: boolean;
}

/** Small, last-writer-wins UI projection shared by Electron and paired web
 * clients. Pane geometry remains local; `selection` is the first visual pane. */
export interface DesktopApi {
  projectRecovery?(projectPath: string, request: ProjectRecoveryRequest): Promise<ProjectRecoveryResponse>;
  /** Immutable process timeline identity injected before renderer modules run. */
  readonly bootContext?: DesktopBootContext;
  /** The daemon connection this Electron window drives; absent on remote
   *  surfaces (phone, browser, another PC's window). */
  readonly connection?: DesktopConnectionIdentity;
  /** Parts of the app in windows of their own; absent where the app has none (phone, browser, server windows). */
  readonly separate?: SeparateWindowsApi;
  /** The host accepts per-route Auto reasoning: `autoEffort` in model
   *  selections and `+noauto` automation model refs. Absent on an older
   *  remote host, which rejects both. */
  readonly routeAutoEffort?: boolean;
  chooseProject(): Promise<string | null>;
  /** Native open-file dialog for a `.jsonl` conversation export; the chosen path or null. */
  chooseConversationImportFile?(): Promise<string | null>;
  /** Fires with each changed conversation-import job snapshot while a job is active. */
  subscribeConversationImportProgress?(listener: (job: ConversationImportJob) => void): () => void;
  chooseFile?(defaultPath?: string | null): Promise<{
    /** The file's path on this PC. */
    absolutePath?: string;
    projectPath: string;
    relPath: string;
    accessToken?: string;
  } | null>;
  chooseFiles?(defaultPath?: string | null): Promise<DesktopLocalPathEntry[] | null>;
  readEditorSettings?(projectPath: string, relPath: string, workspaceFile?: string): Promise<DesktopEditorSettings>;
  readMarkdownDefaultView?(): Promise<DesktopEditorSettings['markdownDefaultView']>;
  writeMarkdownDefaultView?(
    view: DesktopEditorSettings['markdownDefaultView']
  ): Promise<DesktopEditorSettings['markdownDefaultView']>;
  readReplyStyle?(): Promise<ReplyStyle>;
  writeReplyStyle?(style: ReplyStyle): Promise<ReplyStyle>;
  /** The news of a version were closed here, or a question asked once was answered: it leaves every client of this core. */
  noteShownOnce?<What extends keyof ShownOnce>(what: What, value: ShownOnce[What]): Promise<void>;
  startProject(projectPath: string): Promise<SessionSnapshot>;
  startProjectTask(projectPath: string): Promise<SessionSnapshot>;
  startTask(): Promise<SessionSnapshot>;
  listProjects(): Promise<DesktopProjectSummary[]>;
  /** Register a folder without entering it (Projects page add dialog). */
  addProject(projectPath: string): Promise<void>;
  openProjectInExplorer(projectPath: string): Promise<void>;
  openMediaAsset?(assetId: string): Promise<void>;
  openMediaFolder?(assetId: string): Promise<void>;
  openExternal(url: string): Promise<void>;
  submitFeedback?(input: DesktopFeedbackInput): Promise<DesktopFeedbackReceipt>;
  /** Desktop-only chat link opener, confined to the conversation's Project:
   *  documents launch their OS app, folders open in the file manager, and
   *  text files come back as 'editor' for the renderer to open itself. */
  openLocalFileLink?(
    projectPath: string,
    href: string,
    confirmedPath?: string
  ): Promise<LocalLinkOpened | FileLaunchConfirmation>;
  /** Desktop-only: a loopback http address that serves a local web page (and
   *  the web assets beside it) for the session browser pane. */
  localPageUrl?(projectPath: string, relPath: string, accessToken?: string): Promise<string>;
  /** Remote-only counterpart of `localPageUrl`: a self-contained HTML document
   *  (relative assets inlined over the encrypted RPC lane) for a sandboxed
   *  `srcdoc` frame, since a browser cannot reach the host's loopback server.
   *  May include `resourceFailures` when any relative resource could not be
   *  embedded. */
  localPageSource?(projectPath: string, relPath: string, accessToken?: string): Promise<string | LocalPageSource>;
  /** Settings → About: gh-CLI star state for the mixdog repo. Desktop-only;
   *  the remote shim omits both and the Star button falls back to the repo
   *  link. */
  githubStarStatus?(): Promise<{ available: boolean; starred: boolean }>;
  starGithub?(): Promise<{ starred: boolean }>;
  /** Settings → Git: GitHub CLI status, guided install, and device-flow
   *  login/logout. Desktop-only; the remote shim omits the whole family. */
  gitCliStatus?(): Promise<DesktopGitCliStatus>;
  installGitCli?(): Promise<DesktopGitCliStatus>;
  /** Extensions → Office: LibreOffice dependency probe + guided install. */
  libreOfficeStatus?(refresh?: boolean): Promise<DesktopLibreOfficeStatus>;
  installLibreOffice?(): Promise<DesktopLibreOfficeStatus>;
  /** Extensions → Computer Use: what this OS still needs before the tool runs
   *  fully (Linux capabilities, macOS grants). Desktop-only. */
  computerReadiness?(): Promise<DesktopComputerReadiness>;
  requestLinuxInputAccess?(): Promise<DesktopComputerInputAccess>;
  openComputerPermissionSettings?(pane: DesktopComputerPermissionPane): Promise<void>;
  /** Windows: the PC access row's Approve — installs the secure-desktop
   *  service (one UAC prompt) or enrolls the paired phones it is missing. */
  approvePcAccess?(): Promise<DesktopPcAccessApproval>;
  githubCliStatus?(): Promise<DesktopGithubCliStatus>;
  installGithubCli?(): Promise<DesktopGithubCliStatus>;
  githubCliLoginStart?(): Promise<DesktopGithubCliLoginFlow>;
  githubCliLoginStatus?(flowId: string): Promise<DesktopGithubCliLoginFlow>;
  /** Lets gh open the device page; false when it already did. With
   *  `openBrowser: false` (remote client) the host opens nothing. */
  githubCliLoginOpenBrowser?(flowId: string, options?: { openBrowser?: boolean }): Promise<boolean>;
  githubCliLoginCancel?(flowId: string): Promise<void>;
  githubCliLogout?(): Promise<DesktopGithubCliStatus>;
  githubCliAccount?(): Promise<DesktopGithubCliAccount>;
  /** Settings → Git: global git identity/defaults (`git config --global`). */
  gitGlobalConfig?(): Promise<DesktopGitGlobalConfig>;
  setGitGlobalConfig?(key: DesktopGitGlobalConfigKey, value: string): Promise<DesktopGitGlobalConfig>;
  renameProject(projectPath: string, alias: string): Promise<void>;
  removeProject(projectPath: string): Promise<void>;
  /** Dock Files tab: lazy per-directory listing. */
  listProjectDir?(projectPath: string, relDir: string): Promise<DesktopDirEntry[]>;
  /** Remote add-project browser: subfolders of an absolute host directory
   *  ('' = the host's home). Directories only; needs no registered project. */
  listHostDirectories?(path: string): Promise<{ path: string; folders: string[]; truncated: boolean }>;
  /** Server-window folder picker: subfolders (git marker, hidden ones only on
   *  request) of an absolute directory on this window's own connection
   *  ('' = the user's home there). */
  listServerDirectories?(
    path: string,
    includeHidden?: boolean
  ): Promise<{ path: string; entries: Array<{ name: string; git: boolean }>; truncated: boolean }>;
  /** Server window: a file of this PC streamed in chunks into the server's
   *  attachment staging folder (`scope` = the session, or a draft). */
  serverUploadBegin?(
    name: string,
    size: number,
    scope: string
  ): Promise<{ uploadId: string; chunkBytes: number; maxBytes: number; inFlightChunks: number }>;
  serverUploadChunk?(uploadId: string, offset: number, bytes: Uint8Array): Promise<{ received: number }>;
  serverUploadCommit?(uploadId: string): Promise<DesktopLocalPathEntry>;
  serverUploadAbort?(uploadId: string): Promise<boolean>;
  /** Server window: "download to this PC", one ranged read per step. */
  serverDownloadBegin?(
    projectPath: string,
    relPath: string,
    accessToken?: string
  ): Promise<{ downloadId: string; name: string; size: number }>;
  serverDownloadStep?(downloadId: string): Promise<{ received: number; size: number; done: boolean }>;
  serverDownloadFinish?(downloadId: string): Promise<{ path: string }>;
  serverDownloadAbort?(downloadId: string): Promise<boolean>;
  /** Opens a file this window downloaded from its server with this PC's app. */
  openServerDownload?(
    path: string,
    confirmedPath?: string,
    /** Ask before launching whatever its type (see `openFilePath`). */
    alwaysConfirm?: boolean | 'link'
  ): Promise<void | FileLaunchConfirmation>;
  /** Server window: whether deleting in this project can use the server's trash. */
  serverTrashInfo?(projectPath: string): Promise<{ available: boolean; path: string }>;
  /** Editor tab: project file IO (traversal-guarded in main). */
  readProjectFile?(
    projectPath: string,
    relPath: string,
    accessToken?: string
  ): Promise<{
    content: string;
    mtimeMs: number;
    binary: boolean;
    tooLarge: boolean;
    /** Oversized or invalidly encoded text: viewable, never saved. */
    readOnly?: boolean;
    readOnlyReason?: 'encoding';
    encoding: DesktopTextFileEncoding;
  }>;
  previewProjectFile?(
    projectPath: string,
    relPath: string,
    accessToken?: string,
    /** Paired device only (never across the preload bridge): a file it must download before it shows. */
    download?: PreviewDownloadOptions
  ): Promise<{
    url: string;
    kind: 'image' | 'pdf' | 'audio' | 'video';
    mime: string;
    mtimeMs: number;
    size: number;
  }>;
  /** A small picture (data URL, at most 640 px wide) of a local HTML or image
   *  file of the project, rendered off screen by the host. Fails for anything
   *  outside the project, other file types, and files that render too slowly. */
  captureFileSnapshot?(
    projectPath: string,
    relPath: string,
    accessToken?: string
  ): Promise<{ dataUrl: string; mtimeMs: number; size: number }>;
  /** Office document shown through the in-app PDF viewer, converting it once
   *  per revision. Electron only: the URL is a local protocol URL, which is
   *  exactly why a paired phone gets pages instead. */
  previewDocumentFile?(
    projectPath: string,
    relPath: string,
    accessToken?: string
  ): Promise<{
    url: string;
    kind: 'pdf';
    mime: string;
    format: string;
    mtimeMs: number;
    size: number;
  }>;
  /** Rasterized pages of the same conversion, for a surface that cannot
   *  display a PDF at all. The reply carries the page count so the viewer can
   *  ask for the rest as it scrolls. `password` opens a password-protected
   *  document for this one request; later page requests need none. */
  previewDocumentPages?(
    projectPath: string,
    relPath: string,
    accessToken?: string,
    options?: { pages?: number[]; maxWidth?: number; password?: string }
  ): Promise<DesktopDocumentPreviewPages>;
  writeProjectFile?(
    projectPath: string,
    relPath: string,
    content: string,
    expectedContent: string,
    accessToken?: string,
    encoding?: DesktopTextFileEncoding
  ): Promise<{ mtimeMs: number }>;
  readEditorBackup?(projectPath: string, relPath: string, accessToken?: string): Promise<DesktopEditorBackup | null>;
  writeEditorBackup?(
    projectPath: string,
    relPath: string,
    content: string,
    expectedContent: string,
    accessToken?: string
  ): Promise<DesktopEditorBackup>;
  deleteEditorBackup?(projectPath: string, relPath: string, accessToken?: string): Promise<void>;
  statProjectFile?(
    projectPath: string,
    relPath: string,
    accessToken?: string
  ): Promise<{ mtimeMs: number; size: number; directory?: boolean }>;
  createProjectEntry?(projectPath: string, relDir: string, name: string, dir: boolean): Promise<void>;
  renameProjectEntry?(projectPath: string, relPath: string, newName: string): Promise<void>;
  /** A server window's daemon moves the entry to the server's trash, or with
   *  `permanent` (asked for explicitly) deletes it for good. */
  trashProjectEntry?(projectPath: string, relPath: string, options?: { permanent?: boolean }): Promise<void>;
  /** Explorer DnD / cut-paste: move an entry into another project folder. */
  moveProjectEntry?(projectPath: string, relPath: string, targetDirRel: string): Promise<void>;
  /** Explorer copy-paste: copy an entry; collisions get "name copy" names. */
  copyProjectEntry?(projectPath: string, relPath: string, targetDirRel: string): Promise<{ name: string }>;
  /** Absolute path of an OS-native dropped File (webUtils.getPathForFile). */
  folderPathForFile?(file: File): string;
  /** Resolve trusted local paths for file-tab opening and internal drag/drop.
   *  On a remote surface a path outside every registered project resolves
   *  only when an assistant reply links it: in `sessionId`'s transcript when
   *  given, otherwise in a conversation this device currently views.
   *  On the desktop `chatLink` describes a chat link's path: a file outside
   *  every Project is addressed in its own folder with no one-off grant. A
   *  chat link to a server (`\\host\share\…`) is refused without
   *  `allowNetwork`: the user opens it, or the conversation's own folder is
   *  there. */
  resolveLocalPaths?(
    paths: string[],
    sessionId?: string,
    options?: { chatLink?: boolean; allowNetwork?: boolean }
  ): Promise<DesktopLocalPathEntry[]>;
  /** Remote surfaces only: downloads of host files to this device
   *  (shared/file-downloads.ts). Absent on the desktop app. */
  fileDownloads?: FileDownloadApi;
  /** Read one local file for an existing attachment flow; capped in main. */
  readLocalFile?(path: string): Promise<DesktopLocalFileData>;
  /** Live refresh: watch a directory (refcounted) and stream change pings. */
  folderWatch?(dir: string, recursive?: boolean): Promise<void>;
  folderUnwatch?(dir: string, recursive?: boolean): Promise<void>;
  subscribeFolderChanges?(listener: (dir: string) => void): () => void;
  /** Monaco definition/reference/document-symbol providers via code_graph. */
  codeGraphQuery?(projectPath: string, mode: 'definition' | 'references' | 'outline', query: string): Promise<string>;
  /** Dynamic project language servers. Unsupported or missing servers quietly
   *  return unavailable so Monaco/code_graph remain the fallback. */
  lspDocument?(input: DesktopLspDocumentInput): Promise<DesktopLspServerState>;
  lspRequest?(input: DesktopLspRequestInput): Promise<DesktopLspRequestResult>;
  lspApplyWorkspaceEdit?(projectPath: string, writes: DesktopWorkspaceTextWrite[]): Promise<void>;
  subscribeLspDiagnostics?(listener: (event: DesktopLspDiagnosticEvent) => void): () => void;
  subscribeLspStatus?(listener: (event: DesktopLspStatusEvent) => void): () => void;
  /** A problem the service or main process detected (sign-in expired, secure
   *  storage failing, a conversation not saved), raised once per condition. */
  subscribeDesktopNotices?(listener: (notice: DesktopNotice) => void): () => void;
  /** The user put a volume's low-disk notice away: it leaves every client of this core for a day. */
  dismissDiskNotice?(volume: string): Promise<void>;
  listSessions(): Promise<DesktopSessionSummary[]>;
  /** Persist and fan out a read cursor. `consumedUnread` covers a completion
   *  marker whose message count did not advance. */
  markSessionRead?(sessionId: string, messageCount: number, consumedUnread?: boolean): Promise<boolean>;
  /** Push channel: fires with a fresh catalog whenever the on-disk session
   *  store changes (any mixdog process). Renderers fall back to their
   *  safety-net poll when the host does not provide it (remote shim). */
  subscribeSessions?(listener: (sessions: DesktopSessionSummary[]) => void): () => void;
  /** The core's deletion of a session (`thread/deleted`), told once per event: the only sign a session is gone. A row a
   *  catalog leaves out is not one. */
  subscribeSessionDeleted?(listener: (sessionId: string) => void): () => void;
  /** Event-driven process-global agent lifecycle pool. */
  listAgentPool?(): Promise<DesktopAgentPoolRow[]>;
  /** Full-text search over session message content. */
  searchSessionContent?(query: string): Promise<DesktopSessionContentMatch[]>;
  subscribeAgentPool?(listener: (agents: DesktopAgentPoolRow[]) => void): () => void;
  renameSession(sessionId: string, title: string): Promise<void>;
  /** Switches an existing session to `route` in place (quota exhausted); starts no turn. */
  continueSessionInModel(sessionId: string, route: DesktopModelSelection): Promise<boolean>;
  /** Arms the session's auto-resume at its quota reset time. */
  scheduleQuotaResume(sessionId: string): Promise<boolean>;
  /** Drops a waiting auto-resume; the session stays stopped. */
  cancelQuotaResume(sessionId: string): Promise<boolean>;
  /** Stops one running background shell job of the session through its
   *  runtime (the task tool's cancel). `stopped` is true only when the job was
   *  actually cancelled; a job that had already ended answers `finished` (its
   *  row shows how it ended, not a failed stop); unknown or failed cancels
   *  carry `error`. */
  stopShellJob?(sessionId: string, taskId: string): Promise<DesktopShellStopResult>;
  /** Explicit "Release anyway" for a shell job whose termination is
   *  unconfirmed: drops its workspace hold in the owning runtime. The caller
   *  confirms with the user first. */
  releaseShellJob?(sessionId: string, taskId: string): Promise<{ released: boolean; error?: string }>;
  /** Reads visible combined output of one background shell job from `offset`,
   *  optionally long-polling up to `waitMs` while the job runs. */
  readShellJobOutput?(
    sessionId: string,
    taskId: string,
    offset?: number,
    waitMs?: number
  ): Promise<DesktopShellJobOutput>;
  /** One line typed for the command that asks (`shellPrompts` section). */
  answerShellPrompt?(promptId: string, text: string): Promise<ShellPromptReplyResponse>;
  /** The same, for an answer nobody else may read. This PC or over SSH only: a paired device has no such call. */
  provideShellPromptSecret?(promptId: string, secret: string): Promise<ShellPromptReplyResponse>;
  actOnShellPrompt?(promptId: string, action: ShellPromptAction): Promise<ShellPromptReplyResponse>;
  /** Whether quota-stopped sessions resume by themselves at reset (default true). */
  getQuotaAutoResume(): Promise<boolean>;
  /** The device name this window's own actions are stamped with (the host's
   *  name locally, the paired client's name on a remote surface). */
  viewerDevice?(): Promise<string>;
  /** The exact path of the host's "no project" working folder: a working
   *  folder equal to it means no Project (shared/task-workspace.ts). */
  getTaskWorkspace?(): Promise<string>;
  /** Remote surface only: the uncapped output of one tool row whose output the
   *  host cut for the phone (`remoteOutputTruncated`); null when it is gone.
   *  A host may return a replay token only if it can authorize that row and
   *  address its exact stored position and revision. A token read must echo
   *  the token or fail, never substitute the current row. */
  readTranscriptItem?(
    sessionId: string,
    itemId: string,
    replayToken?: string
  ): Promise<{
    id: string;
    result?: unknown;
    rawResult?: unknown;
    uiDiff?: unknown;
    withheld?: true;
    replayToken?: string;
  } | null>;
  setQuotaAutoResume(enabled: boolean): Promise<boolean>;
  setSessionArchived?(sessionId: string, archived: boolean): Promise<void>;
  /** The agent contact's one home thread, resolved by the host from the agent
   *  id and created on its first open; the same id on every device. */
  openAgentHome?(agentId: string): Promise<{ sessionId: string }>;
  /** "대화 새로 시작": the same home id, now empty; the conversation so far is
   *  kept archived under `archivedSessionId` (null when it had no turns). */
  resetAgentHome?(agentId: string): Promise<{ sessionId: string; archivedSessionId: string | null }>;
  /** "이 에이전트가 기억하는 것": the agent's own memory pool, every entry. */
  listAgentMemory?(agentId: string): Promise<DesktopAgentMemoryEntry[]>;
  /** Delete one entry of the agent's own memory (a list's `id`/`indexRevision`). */
  deleteAgentMemory?(agentId: string, entry: Pick<DesktopAgentMemoryEntry, 'id' | 'indexRevision'>): Promise<void>;
  /** Group rooms: `create` ({ name, members }) → `{ sessionId, roomId }`,
   *  `update` (roomId, patch), `continue` (roomId) runs another bounded
   *  batch, `leave` (roomId) archives it, `remove` (roomId) deletes it. */
  agentRoomAction?(action: string, args: unknown[]): Promise<unknown>;
  setSessionFavorite?(sessionId: string, favorite: boolean): Promise<void>;
  /** Move a session to a registered project path ('' = no project, the task
   *  workspace) by changing its working folder. Refused while its turn runs
   *  or while it works in a managed worktree. */
  setSessionProject?(sessionId: string, projectPath: string): Promise<void>;
  deleteSession(sessionId: string): Promise<SessionSnapshot>;
  /** /inherit — copy this conversation into a NEW session id that runs on the
   *  supplied (currently selected) model. The source session is left as it is,
   *  so both transcripts continue from the same point. */
  inheritSession(
    sourceSessionId: string,
    route?: DesktopModelSelection | null,
    options?: DesktopInheritOptions | null
  ): Promise<DesktopInheritResult>;
  /** Settings → Connection: pairing QRs + URLs for the phone remote. Only
   *  the in-process desktop implements it (null while the bridge is off);
   *  the remote shim omits it — a phone never needs its own pairing card.
   *  `activate: false` only reads: it never starts the relay or activates
   *  remote access on an install that has not used it yet. Default true. */
  getRemoteAccessInfo?(options?: { activate?: boolean }): Promise<DesktopRemoteAccessInfo | null>;
  /** The setup status reads any window of this Desktop answers (`setup/hostRequest`, sent to a Desktop window's own
   *  socket, never a phone): the request id to claim, once per offer (a read is offered again when the window that claimed
   *  it closed). Reads told before the first subscription are handed to it. Desktop windows only. */
  subscribeSetupHostRequests?(listener: (requestId: string) => void): () => void;
  /** The pages the setup tool asks this app to open for a conversation (`setup/hostRequest` with `open`). */
  subscribeSetupOpenRequests?(listener: (request: SetupOpenRequest) => void): () => void;
  /** Reads the Connection state when the app feed sends a stub instead of an inline roster. Never activates. */
  getRemoteConnectionState?(): Promise<DesktopRemoteConnectionState>;
  /** Settings → Connection: revoke every paired phone by minting a new
   *  pairing token and restarting the bridge/relay legs. */
  rotateRemoteAccess?(): Promise<DesktopRemoteAccessInfo | null>;
  /** Settings → Connection: revoke one browser while preserving every other
   *  browser's individual credential. */
  revokeRemoteAccessClient?(clientId: string): Promise<DesktopRemoteAccessInfo | null>;
  /** "Use this PC from other devices" and this PC's name. `defaultName` is the OS hostname. */
  getRemoteAccessSettings?(): Promise<DesktopRemoteAccessSettings>;
  /** Off closes the relay link (no codes, no claims) but keeps paired devices. */
  setRemoteAccessEnabled?(enabled: boolean): Promise<DesktopRemoteAccessSettings>;
  /** Trimmed, max 64 chars; empty resets to `defaultName`. */
  setRemotePcName?(name: string): Promise<DesktopRemoteAccessSettings>;
  /** Fires when the switch or the PC name changes. */
  subscribeRemoteAccessSettings?(listener: (settings: DesktopRemoteAccessSettings) => void): () => void;
  /** Local nickname for a paired device on this PC; empty clears it. Refetch
   *  `getRemoteAccessInfo` for the updated list. */
  setRemoteClientAlias?(clientId: string, alias: string): Promise<void>;
  /** Local alias for a saved PC; empty resets to the name it announced. */
  renameRemoteHost?(id: string, name: string): Promise<void>;
  /** "Connect to another PC": hosts saved on this machine. Native desktop only. */
  listRemoteHosts?(): Promise<DesktopRemoteHost[]>;
  /** Redeems the main PC's 6-digit code, saves that host and opens its remote
   *  window, which asks the host for approval. */
  connectRemoteHostByCode?(code: string): Promise<DesktopRemoteHost>;
  /** Settings → Connection → Connect to this PC: the 6-digit code. 'ensure'
   *  returns the live one (minting it if needed), 'renew' replaces it, and
   *  'release' withdraws it when the screen closes. */
  getRemotePairCode?(
    action: 'ensure' | 'renew' | 'release'
  ): Promise<DesktopRemotePairCode | DesktopRemotePairCodeUnsupported | null>;
  /** A remote window's PC switcher asked this machine to show Settings →
   *  Connection → Connect to another PC. */
  subscribeShowConnectionSettings?(listener: () => void): () => void;
  /** Opens (or focuses) a saved host's remote window. */
  openRemoteHost?(id: string): Promise<DesktopRemoteHost[]>;
  /** Closes the host's window and clears its stored pairing. */
  forgetRemoteHost?(id: string): Promise<DesktopRemoteHost[]>;
  /** SSH servers saved on this machine (Settings → Connection, PC menu). */
  sshListHosts?(): Promise<DesktopSshHost[]>;
  /** Local name of a saved SSH server. */
  sshRenameHost?(id: string, name: string): Promise<DesktopSshHost[]>;
  /** Forgets a saved server: its host-key claims and generated ssh config on this PC, then the entry; the server and its window
   *  are untouched. Answers with the remaining servers and what was removed. */
  sshForgetHost?(id: string): Promise<DesktopSshForgetResult>;
  /** Opens (or focuses) a saved server's window. A failure comes back as a result, not a rejection. */
  sshOpenHost?(id: string): Promise<DesktopSshConnectResult>;
  /** Host aliases of ~/.ssh/config (wildcard patterns skipped). */
  sshConfigHosts?(): Promise<DesktopSshConfigHost[]>;
  /** Reads the server's host key, compares it with this PC's known_hosts and
   *  opens an attempt (main-minted `attemptId`) that the calls below name. */
  sshInspectHostKey?(target: string): Promise<DesktopSshInspection>;
  /** Connects the inspected address, saves the server and opens its window. Progress arrives through `subscribeSshProgress`. */
  sshConnect?(request: DesktopSshConnectRequest): Promise<DesktopSshConnectResult>;
  sshCancel?(attemptId: string): Promise<void>;
  /** Answers a question ssh asked (passphrase, password, one-time code); null cancels it. */
  sshAskpassReply?(attemptId: string, requestId: string, secret: string | null): Promise<void>;
  /** Removes Mixdog from a saved server over ssh (optionally with its work history), then optionally forgets the entry. */
  sshCleanupHost?(id: string, request: DesktopSshCleanupRequest): Promise<DesktopSshCleanupResult>;
  /** The same for a server that was never saved (its first connection failed), by the address the connect dialog was given;
   *  `request.forget` does not apply. */
  sshCleanupTarget?(target: string, request: DesktopSshCleanupRequest): Promise<DesktopSshCleanupResult>;
  /** Per-server settings: folder, login key file, auto-reconnect. */
  sshUpdateHostSettings?(id: string, settings: DesktopSshHostSettings): Promise<DesktopSshHost[]>;
  subscribeSshAskpass?(listener: (request: DesktopSshAskpass) => void): () => void;
  /** `ref`: a saved server's id or an address; a server window always gets its own server. */
  sshDiagnosticsLog?(ref: string): Promise<DesktopSshLogView>;
  /** The text to copy for a bug report: app, OS, ssh version, the redacted ssh -G summary and the last log lines. */
  sshDiagnosticsCopy?(ref: string): Promise<string>;
  /** The last 200 lines of the server's daemon.log. */
  sshServerLog?(ref: string): Promise<DesktopSshServerLog>;
  subscribeSshCleanupProgress?(listener: (progress: DesktopSshCleanupProgress) => void): () => void;
  subscribeSshProgress?(listener: (progress: DesktopSshProgress) => void): () => void;
  /** The provider logins stored on a saved server (its window must be attached with server accounts). */
  sshServerLogins?(id: string): Promise<DesktopSshServerLogins>;
  /** Starts a subscription login on the server and opens it in this PC's browser. */
  sshServerLoginBegin?(id: string, provider: string): Promise<DesktopSshServerLoginFlow>;
  sshServerLoginStatus?(id: string, flowId: string): Promise<DesktopSshServerLoginFlow>;
  /** A server login's later states, pushed by the server's core as it progresses (`login:<flowId>` feed). */
  subscribeSshServerLoginUpdated?(
    listener: (update: { id: string; flow: DesktopSshServerLoginFlow }) => void
  ): () => void;
  /** Completes a pending login with the address the browser was redirected to. */
  sshServerLoginComplete?(id: string, flowId: string, redirectUrl: string): Promise<DesktopSshServerLoginFlow>;
  sshServerLoginCancel?(id: string, flowId: string): Promise<void>;
  /** Stores an API key on the server. */
  sshServerLoginSaveKey?(id: string, provider: string, key: string): Promise<void>;
  /** Removes a provider login from the server. */
  sshServerLoginLogout?(id: string, provider: string): Promise<void>;
  /** Deletes a custom provider (and its models) from the server. */
  sshServerLoginRemoveCustom?(id: string, provider: string): Promise<void>;
  /** A server window's link to its daemon; null in this PC's window. */
  getConnectionLink?(): Promise<DesktopConnectionLinkView | null>;
  subscribeConnectionLink?(listener: (view: DesktopConnectionLinkView) => void): () => void;
  subscribeConnectionNotice?(listener: (notice: DesktopConnectionNotice) => void): () => void;
  /** Reconnects this server window now; a stopped connection is opened again. */
  retryConnection?(): Promise<void>;
  /** Runs the waiting reconnect attempt now instead of after its countdown. */
  retryConnectionNow?(): Promise<void>;
  /** Closes this server window (detaches; the server keeps running). */
  closeConnectionWindow?(): Promise<void>;
  /** Shows Settings → Connection in this PC's window. */
  openConnectionSettings?(): Promise<void>;
  /** "Reopen server windows when the app starts" (this PC's window only). */
  getReopenServerWindows?(): Promise<boolean>;
  setReopenServerWindows?(enabled: boolean): Promise<boolean>;
  subscribeServerRestoreProgress?(listener: (progress: DesktopServerRestoreProgress) => void): () => void;
  /** The reopenings still running or failed when this window subscribed. */
  getServerRestoreProgress?(): Promise<DesktopServerRestoreProgress[]>;
  /** Server window's Ports panel: the view as last pushed. */
  listServerPorts?(): Promise<DesktopServerPortsView>;
  /** The saved SSH servers or remote PCs, or which of them are open, changed: read the lists again. */
  subscribeHostListsChanged?(listener: () => void): () => void;
  subscribeServerPorts?(listener: (view: DesktopServerPortsView) => void): () => void;
  /** Forwards a server port to 127.0.0.1 on this PC (the same number when free, unless `localPort` is given). */
  forwardServerPort?(remotePort: number, localPort?: number | null): Promise<DesktopPortForward>;
  stopServerPortForward?(remotePort: number): Promise<void>;
  dismissServerPort?(port: number): Promise<void>;
  /** Opens http://127.0.0.1:<local>/ of an active forward in this PC's default browser. */
  openServerPortInBrowser?(remotePort: number): Promise<void>;
  /** This PC's window: a server window needs the user's connect attempt
   *  (sign in again, or confirm a changed host key). */
  subscribeConnectionSignIn?(listener: (server: { id: string; name: string; target: string }) => void): () => void;
  /** Web Push. Only the relay shim implements these — an Electron window has
   *  the taskbar/dock signal instead, and its absence is what hides the
   *  notification toggle outside the web app. */
  pushPublicKey?(): Promise<string>;
  registerPushSubscription?(input: { endpoint: string; p256dh: string; auth: string }): Promise<boolean>;
  removePushSubscription?(endpoint: string): Promise<boolean>;
  /** A web app with no credential is asking to connect. Only the in-process
   *  desktop implements these: the approval has to happen where the user is. */
  subscribeRemoteClientClaim?(listener: (claim: DesktopRemoteClientClaim) => void): () => void;
  listRemoteClientClaims?(): Promise<DesktopRemoteClientClaim[]>;
  resolveRemoteClientClaim?(claimId: string, approved: boolean): Promise<boolean>;
  /** A persisted transcript tail for paint only. Does not open or follow the session. */
  previewSession?(sessionId: string): Promise<SessionSnapshot | null>;
  /** The core's own record of a session (`thread/read` of its header, no items), listed or not; rejects with the core's
   *  `threadNotFound` when the session does not exist. */
  readSessionRecord?(sessionId: string): Promise<DesktopSessionRecord>;
  /** `retry`: the user's Retry of a transcript that did not arrive; the host starts a new attach instead of waiting on the
   *  one that is out. */
  prefetchSession?(
    sessionId: string,
    transcriptItemLimit?: number,
    readTraceId?: string,
    options?: { retry?: boolean }
  ): Promise<boolean>;
  /** A historical-position read (rows next to one row), outside the session's
   *  shared window: nothing is published. */
  readTranscriptHistory?(
    sessionId: string,
    request: DesktopTranscriptHistoryRequest
  ): Promise<DesktopTranscriptHistoryPage>;
  /** A positioned transcript (`transcriptPositioned`): the window the core holds for this connection follows the reader. The
   *  rows it brings, and those it lets go, arrive as the session's state. False when the move could not be served. */
  moveTranscriptWindow?(sessionId: string, move: DesktopTranscriptMove): Promise<boolean>;
  /** The prompts the session can be rewound to, newest first, from the stored history (not the rows this window holds). */
  listRewindTargets?(
    sessionId: string,
    options?: { cursor?: string; limit?: number }
  ): Promise<{ data: DesktopRewindTarget[]; nextCursor?: string }>;
  /** `thread/undo/preview`: preview an "undo to this point" operation for a canonical prompt occurrence. */
  previewUndo?(sessionId: string, position: string): Promise<DesktopUndoPreview>;
  /** `thread/undo`: commit an idempotent "undo to this point" operation. */
  undoToPoint?(sessionId: string, request: DesktopUndoRequest): Promise<DesktopUndoResult>;
  /** `thread/undo/abandon`: give up a pending undo before the conversation is cut. */
  abandonUndo?(sessionId: string, opId: string): Promise<DesktopUndoResult>;
  /** `thread/repair`: a damaged conversation goes on from before its damage, which is kept aside. */
  repairSession?(sessionId: string): Promise<DesktopThreadRepairResult>;
  /** Replay a visible lane after its renderer baseline was lost. `cachedOnly` only redelivers an already published live frame. */
  resyncSessionState?(sessionId: string, options?: { fresh?: boolean; cachedOnly?: boolean }): void | Promise<boolean>;
  /** Register every visible session for owner-pipe mirroring. */
  setVisibleSessions?(sessionIds: string[]): Promise<boolean>;
  /** `includeIgnored` also searches gitignored folders (chat file links);
   *  `includeDirectories` also returns folders as `path/` (@-mentions). */
  searchProjectFiles(
    projectIdOrWorkspaceId: string,
    query: string,
    limit?: number,
    includeIgnored?: boolean,
    includeDirectories?: boolean
  ): Promise<string[]>;
  searchWorkspaceText?(
    projectPath: string,
    options: DesktopWorkspaceTextSearchOptions
  ): Promise<DesktopWorkspaceTextSearchResult>;
  replaceWorkspaceText?(
    projectPath: string,
    options: DesktopWorkspaceTextSearchOptions,
    replacement: string,
    relPaths?: string[]
  ): Promise<DesktopWorkspaceTextReplaceResult>;
  getSnapshot(): Promise<SessionSnapshot>;
  subscribeState(listener: (snapshot: SessionSnapshot) => void): () => void;
  /** Fire-and-forget: the sessions this window paints right now (one active
   *  tab per pane). A completion in one of them is not notified while the
   *  window is focused; every other session still notifies. `coveredSessionIds`
   *  are the panes' sessions a modal or an expanded sheet covers. */
  reportScreenSessions?(sessionIds: string[], coveredSessionIds?: string[]): void;
  /** Desktop pet (this PC's app window only): the setting, its changes from
   *  the pet's own menu, and the followed session's state for the pet. */
  getDesktopPetConfig?(): Promise<DesktopPetConfig>;
  setDesktopPetEnabled?(enabled: boolean): Promise<DesktopPetConfig>;
  setDesktopPetOption?(name: DesktopPetOption, value: boolean): Promise<DesktopPetConfig>;
  /** The bot's size in percent (DESKTOP_PET_SCALES). */
  setDesktopPetScale?(scale: number): Promise<DesktopPetConfig>;
  resetDesktopPetPosition?(): Promise<DesktopPetConfig>;
  subscribeDesktopPetConfig?(listener: (config: DesktopPetConfig) => void): () => void;
  /** The pet menu's Settings item asks this window for Settings → Bots. */
  subscribeDesktopPetOpenSettings?(listener: () => void): () => void;
  /** Where the composer-pinned bot stands: over the transcript's column,
   *  and the width it takes at the composer's right end. */
  subscribeDesktopPetAppLayout?(listener: (layout: DesktopPetAppLayout) => void): () => void;
  publishDesktopPet?(state: DesktopPetState): void;
  /** The focused pane's composer card and its island pill's centre line
   *  (CSS px), or null when no card shows. */
  publishDesktopPetComposer?(composer: DesktopPetComposer | null): void;
  /** The app's chat look for the overlay. */
  publishDesktopPetTheme?(theme: DesktopPetTheme): void;
  /** The app's open floating layers: a backdrop modal hides the overlay, the rest cut it. */
  publishDesktopPetLayers?(layers: DesktopPetLayers): void;
  /** Whether the representative bot exists (the overlay needs it). */
  publishDesktopPetAvailable?(available: boolean): void;
  /** Fire-and-forget renderer perf timing line (MIXDOG_DESKTOP_PERF=1 only). */
  perfLog?(line: string): void;
  /** The opt-in renderer performance probe (shared/renderer-probe.ts). */
  readonly rendererProbe?: DesktopRendererProbeApi;
  /** Privacy-bounded renderer failure/performance evidence; user content is never sent. */
  rendererDiagnostic?(diagnostic: DesktopRendererDiagnostic): void;
  /** First React commit signal — main defers window.show until it lands. */
  rendererReady?(): void;
  /** The running version's banner was closed or followed (or it has no notes): main retires its pending announcement. */
  acknowledgeWhatsNew?(version: string): void;
  /** The pane layout's main-process copy in the profile (Chromium can lose the
   *  localStorage one): the text last written, or null. Synchronous so the
   *  first paint can use it; absent on the phone/remote surface. */
  readPaneLayoutFile?(): string | null;
  /** Mirrors the pane layout the renderer just persisted to that profile file. */
  writePaneLayoutFile?(layout: string): void;
  /** One of the window's large caches, kept by the main process (renderer-cache.ts): the text last written, or
   *  null. Synchronous so the first paint can use it; absent on the phone/remote surface. */
  readRendererCache?(name: RendererCacheName): string | null;
  writeRendererCache?(name: RendererCacheName, text: string): void;
  /** Dock terminal: create or reattach the shared PTY (main-process owned). `size` is the pane's grid a shell this call starts
   *  starts at (the core's default without it); a running shell keeps its own. `spawned`: this call started the shell.
   *  `replayGrids`: the core's `[{at, cols, rows}]`, the grids the replay was written at (read by `terminalReplayGrids`); absent
   *  from a core that does not record them. `conptyBuild`: the Windows build whose pseudoconsole runs the shell; absent elsewhere. */
  termEnsure?(
    id: string | null,
    cwd?: string | null,
    shell?: string | null,
    size?: { cols: number; rows: number } | null
  ): Promise<{
    id: string;
    replay: string;
    sizeOwner?: { cols: number; rows: number; own: boolean };
    replayGrids?: unknown;
    spawned?: unknown;
    conptyBuild?: unknown;
  }>;
  /** Warm-ups: attach to a PTY that is already running (its replay), or null
   *  when it is not running. Never starts or changes a process. */
  termAttach?(id: string): Promise<{
    id: string;
    replay: string;
    sizeOwner?: { cols: number; rows: number; own: boolean };
    replayGrids?: unknown;
    conptyBuild?: unknown;
  } | null>;
  /** Detach this window's output feed subscription for a hidden terminal without ending its PTY. */
  termDetach?(id: string): void;
  termWrite?(id: string, data: string): void;
  /** `phoneOwner`: the phone showing this terminal owns the PTY size (a
   *  non-positive size releases it); other views follow instead of fitting. */
  termResize?(id: string, cols: number, rows: number, phoneOwner?: boolean): void;
  termAcknowledge?(id: string, charCount: number): void;
  termDispose?(id: string): Promise<void>;
  subscribeTermData?(
    listener: (event: { id: string; data: string; reset?: true; replayGrids?: unknown }) => void
  ): () => void;
  /** A phone claimed, released or lost a PTY's size; other views follow or re-fit. */
  subscribeTermSizeOwner?(listener: (event: TerminalSizeOwnerEvent) => void): () => void;
  /** Every live terminal whose command activity is known (integrated shells). */
  termActivity?(): Promise<TerminalActivityEvent[]>;
  /** This view shows `id` focused (renewed while it stays so) or left it. */
  termFocus?(id: string, focused: boolean): void;
  subscribeTermActivity?(listener: (event: TerminalActivityEvent) => void): () => void;
  /** Shells detected on this machine for the terminal strip's picker. */
  termProfiles?(): Promise<Array<{ id: string; label: string; path: string; default?: boolean }>>;
  /** Dock Git panel: plain git CLI over the active project directory. */
  gitStatus?(cwd: string, options?: DesktopGitStatusOptions): Promise<DesktopGitStatus>;
  gitBranches?(cwd: string): Promise<DesktopGitBranch[]>;
  gitRenameBranch?(cwd: string, branch: string, nextBranch: string): Promise<string>;
  gitDeleteBranch?(cwd: string, branch: string): Promise<string>;
  gitDiff?(cwd: string, path: string, staged?: boolean, worktreeOnly?: boolean, untracked?: boolean): Promise<string>;
  gitApplyPatch?(cwd: string, path: string, patch: string, reverse?: boolean): Promise<void>;
  gitStage?(cwd: string, paths: string[]): Promise<void>;
  gitUnstage?(cwd: string, paths: string[]): Promise<void>;
  /**
   * `scope: 'extension'` writes the unanchored `*<ext>` rule derived from the
   * path's own extension; omitted/`'file'` keeps the rooted literal path.
   */
  gitIgnore?(cwd: string, path: string, scope?: DesktopGitIgnoreScope): Promise<void>;
  gitCommit?(cwd: string, message: string): Promise<string>;
  /**
   * Commit only `paths` (`git commit -m <message> -- <paths>`): every other
   * index entry survives untouched and each listed path commits its worktree
   * content, so the caller never stages or unstages around a commit.
   */
  gitCommitPaths?(cwd: string, message: string, paths: string[]): Promise<string>;
  gitAmend?(cwd: string, message?: string, paths?: string[], expectedHead?: string): Promise<string>;
  gitUndoLastCommit?(cwd: string, expectedHead?: string): Promise<string>;
  gitStash?(cwd: string, message?: string): Promise<string>;
  gitStashPop?(cwd: string): Promise<string>;
  gitStashList?(cwd: string): Promise<DesktopGitStashEntry[]>;
  gitStashApply?(cwd: string, ref: string): Promise<string>;
  gitStashDrop?(cwd: string, ref: string): Promise<string>;
  ghPrList?(cwd: string): Promise<DesktopPullRequestCategory[]>;
  githubRequest?(cwd: string, input: GithubRequest): Promise<GithubResult>;
  ghPrDefaultBranch?(cwd: string): Promise<string>;
  ghPrCreate?(cwd: string, input: DesktopPullRequestCreateInput): Promise<DesktopPullRequestEntry>;
  ghPrView?(cwd: string, number: number): Promise<DesktopPullRequestDetail>;
  ghPrCheckout?(cwd: string, number: number): Promise<string>;
  /** GitHub refuses it when the pull request's head is no longer `expectedHead`. */
  ghPrMerge?(
    cwd: string,
    number: number,
    method: 'merge' | 'squash' | 'rebase',
    expectedHead?: string
  ): Promise<string>;
  ghPrDiff?(cwd: string, number: number): Promise<string>;
  gitPush?(cwd: string): Promise<string>;
  gitFetch?(cwd: string): Promise<string>;
  gitPull?(cwd: string): Promise<string>;
  gitSync?(cwd: string): Promise<string>;
  gitContinue?(cwd: string): Promise<string>;
  gitAbortOperation?(cwd: string): Promise<string>;
  gitRevert?(cwd: string, path: string, untracked: boolean, mode?: 'worktree' | 'all'): Promise<void>;
  gitLog?(cwd: string, query?: string, skip?: number, limit?: number): Promise<DesktopGitLogEntry[]>;
  gitShow?(cwd: string, hash: string): Promise<DesktopGitCommitDetails>;
  gitShowDiff?(cwd: string, hash: string, path: string): Promise<string>;
  /** Island Git request: read-only snapshot of status, diffs, history and the branch's PR. */
  gitRequestContext?(cwd: string, input: { paths: string[]; base: string }): Promise<DesktopGitRequestContext>;
  /** Diff tab editor mode: file content at `HEAD`/`:0`/commit (null if absent). */
  gitShowFile?(cwd: string, rev: string, path: string): Promise<string | null>;
  /**
   * History context menu, gated narrowly: only
   * cherry-pick refuses on top of a live operation or a dirty worktree
   * (naming the files), checkout/branch carry safe local changes across, and
   * revert is left to git. A conflicted cherry-pick/revert stays resolvable
   * through `gitContinue`/`gitAbortOperation`.
   *
   * `--hard` reset refuses a dirty worktree outright. `--mixed` reset rewrites
   * the index — staged work becomes unstaged — so it REPORTS a dirty worktree
   * (message naming the files, `code: 'git-reset-dirty-worktree'`) instead of
   * doing it silently; pass `confirmedDirty` once the user has confirmed.
   */
  gitResetToCommit?(
    cwd: string,
    hash: string,
    mode: 'soft' | 'mixed' | 'hard',
    confirmedDirty?: boolean
  ): Promise<string>;
  gitRevertCommit?(cwd: string, hash: string): Promise<string>;
  gitCherryPickCommit?(cwd: string, hash: string): Promise<string>;
  gitCreateTag?(cwd: string, tag: string, hash: string): Promise<string>;
  gitDeleteTag?(cwd: string, tag: string): Promise<string>;
  /**
   * Changes view: the working tree (incl. untracked) vs merge-base(default branch, HEAD)
   * for `branch` (default), or vs `HEAD` for `uncommitted`. Paths are repo-root-relative.
   */
  gitReview?(cwd: string, source?: DesktopGitReviewSource): Promise<DesktopGitReview>;
  gitReviewDiff?(cwd: string, path: string, untracked?: boolean, source?: DesktopGitReviewSource): Promise<string>;
  /** Batch `gitReviewDiff` (at most 512 files): one git diff plus untracked reads. */
  gitReviewDiffs?(
    cwd: string,
    files: DesktopGitReviewDiffRequest[],
    source?: DesktopGitReviewSource
  ): Promise<DesktopGitReviewDiffs>;
  /** Review file context menu: OS-level reveal/open for a project-relative file. */
  revealFile?(cwd: string, path: string, accessToken?: string): Promise<void>;
  openFilePath?(
    cwd: string,
    path: string,
    accessToken?: string,
    confirmedPath?: string,
    /** Ask before launching whatever its type: the default-app open offered
     *  for any file, where a type list cannot know what the OS runs. `'link'`:
     *  a pressed chat link, which asks for more types. */
    alwaysConfirm?: boolean | 'link'
  ): Promise<void | FileLaunchConfirmation>;
  /** Transcript attachment chip: hand a submitted image to the OS viewer. The
   *  renderer holds those bytes only as a session-lifetime preview data URL, so
   *  they travel here and the main process owns the temp file. */
  openAttachmentImage?(dataUrl: string, name?: string): Promise<void>;
  /** Image data URL of a stored attachment blob by its content-addressed ref,
   *  for a thumbnail: downscaled (longest side ≤ 320 px) on the desktop, the
   *  bounded original for a paired phone; null when missing, unreadable or not
   *  an image. */
  readAttachmentThumbnail?(attachmentRef: string): Promise<string | null>;
  /** The `size` bytes the PC keeps under a content hash, as base64: a schedule's or webhook's file, which its row names by
   *  that reference. Null when the PC no longer has them. */
  readStoredFile?(ref: string, size: number): Promise<string | null>;
  /** An attachment a message of this session carries, by id (the content hash
   *  recorded in the message metadata, or an older image's own reference),
   *  read from the host's attachment store as a `data:` URL. Rejects for an id
   *  the session's transcript does not name. Desktop windows only. */
  readSessionAttachment?(
    sessionId: string,
    attachmentId: string
  ): Promise<{ name: string; mimeType: string; size: number; dataUrl: string }>;
  /** A paired device: opens that attachment through the remote file preview —
   *  a staged file on the PC plus a one-file grant scoped to the session
   *  (`accessToken`), like any previewable file row. */
  openSessionAttachment?(sessionId: string, attachmentId: string): Promise<DesktopLocalPathEntry>;
  /** Any `data:` attachment → OS app, keeping the (safe) extension of `name`.
   *  `confirmedPath` and `alwaysConfirm` as in `openFilePath`. */
  openAttachmentFile?(
    dataUrl: string,
    name: string,
    confirmedPath?: string,
    alwaysConfirm?: 'link'
  ): Promise<void | FileLaunchConfirmation>;
  /** Writes a `data:` attachment to the temp dir and returns a one-file access
   *  grant, so the editor pane can open it like a chat file link. */
  stageAttachmentFile?(dataUrl: string, name: string): Promise<DesktopLocalPathEntry>;
  /** Save an http(s) or data URL through a save dialog; false when cancelled. */
  saveFileAs?(source: string, suggestedName?: string): Promise<boolean>;
  getUpdaterState(): Promise<DesktopUpdaterState>;
  subscribeUpdaterState(listener: (state: DesktopUpdaterState) => void): () => void;
  checkForDesktopUpdate(): Promise<DesktopUpdaterState>;
  /** Installs the downloaded update. Held back (state stays `ready` with
   *  `busyTasks`) while agent tasks run or are unknown, unless `confirmed`. */
  showDesktopUpdate(confirmed?: boolean): Promise<DesktopUpdaterState>;
  /** Atomically materialize a renderer-only draft and accept its first prompt. */
  submitNewTask(
    prompt: DesktopPromptContent,
    options?: DesktopSubmitOptions,
    draft?: DesktopNewTaskDraft
  ): Promise<DesktopNewTaskSubmitResult>;
  /** Split panes: prompt/abort/approvals addressed to any pooled live
   *  session (active or parked), keyed by sessionId. */
  submitToSession(sessionId: string, prompt: DesktopPromptContent, options?: DesktopSubmitOptions): Promise<boolean>;
  abortSession(sessionId: string, options?: DesktopAbortOptions): Promise<unknown>;
  /** "Send now": the running turn ends taken over by the queued message. One command per press; the receipt says what
   *  became of the message. */
  takeOverTurn(sessionId: string, takeover: DesktopTurnTakeover): Promise<DesktopTurnTakeoverReceipt>;
  resolveToolApprovalForSession(sessionId: string, id: string, decision: ToolApprovalDecision): Promise<boolean>;
  /** Secret input card: hands the value to this PC's main process for the
   *  request id; it is filled into the target field and never leaves this
   *  PC. Absent on a paired remote client. */
  provideSecretInput?(requestId: string, value: string): Promise<boolean>;
  /** The value a takeover ends in (handoff-answer.ts HandoffValue), handed over
   *  before the card answers done; false when it was not taken. A paired remote
   *  client has it while its host advertises `secretInput`: the value crosses
   *  the end-to-end encrypted channel once and is never queued or sent again,
   *  so a lost link rejects and the person enters it anew. */
  provideHandoffValue?(requestId: string, value: string): Promise<boolean>;
  /** Resolves true once the agent is stopped for takeover `id` (its commands
   *  refused, in-flight work drained), false when it ends first. Desktop only. */
  takeoverReady?(sessionId: string, id: string): Promise<boolean>;
  /** Settings › Notifications (contract-notifications.ts): every device's
   *  preferences, read and written on the PC; a paired device reaches them
   *  through the remote shim. A write broadcasts a settings change. */
  getNotificationPreferences?(): Promise<NotificationPreferencesState>;
  setNotificationPreferences?(
    deviceId: string,
    patch: NotificationPreferencesPatch
  ): Promise<NotificationPreferencesState>;
  /** One notification to that device now, through the same channel and gates a real one uses (except quiet hours). */
  sendTestNotification?(deviceId: string): Promise<{ ok: boolean; message?: string }>;
  /** Conversation overrides (list right-click, conversation header bell). Expired mutes are not listed. */
  listConversationNotifications?(): Promise<ConversationNotificationOverride[]>;
  setConversationNotification?(
    target: NotificationTarget,
    setting: ConversationNotificationSetting
  ): Promise<ConversationNotificationOverride[]>;
  /** Per-session live snapshot lane covering every pooled session runtime. */
  subscribeSessionState(listener: (update: DesktopSessionStateUpdate) => void): () => void;
  /** The position this window's connection has received on the session's feed, null when it does not follow the session.
   *  Read after a call's reply, it is at or past everything that call's mutation published on the feed. */
  sessionStreamPosition(sessionId: string): Promise<DesktopStreamPosition | null>;
  listProviderModels(options?: DesktopModelCatalogOptions): Promise<DesktopModelOption[]>;
  /** sessionId addresses a pane. Omitted routes through the control session
   *  for settings that are not owned by a conversation. */
  setModelRoute(selection: DesktopModelSelection, sessionId?: string): Promise<SessionSnapshot>;
  setFast(enabled: boolean, sessionId?: string): Promise<SessionSnapshot>;
  readSettings(): Promise<DesktopSettings>;
  updateSetting(key: DesktopSettingKey, enabled: boolean): Promise<DesktopSettings>;
  /** Desktop-only: notification sound volume in percent. */
  setNotificationVolume?(volume: number): Promise<DesktopSettings>;
  /** Settings → Bots: how many bot-to-bot handoffs in a row are allowed (1-20). */
  setBotHandoffLimit?(limit: number): Promise<DesktopSettings>;
  /** Settings → General → Sessions: auto-archive / auto-delete days (0 = never). */
  setSessionRetention?(key: SessionRetentionSettingKey, days: number): Promise<DesktopSettings>;
  /** Settings → Browser: the site-permission defaults and exceptions. */
  setBrowserPermissions?(policy: BrowserPermissionPolicy): Promise<DesktopSettings>;
  /** Desktop-only: play the notification sound at the saved volume. */
  previewNotificationSound?(): Promise<string>;
  /** A desktop setting or the global Git identity was written (here or on the host). */
  subscribeSettingsChanged?(listener: (change: SettingsChange) => void): () => void;
  /** A turn review may read differently now (TURN_REVIEW_CHANGED_EVENT). */
  subscribeTurnReviewChanged?(listener: () => void): () => void;
  /** Pushed sections of the core this window drives, and the detail calls the pushed state does not carry. */
  readonly sections?: DesktopSectionsApi;
  /** The configured orchestration default changed (any writer; only when its value differs).
   *  An older host never emits it. */
  subscribeOrchestrationModeChanged?(listener: (change: OrchestrationModeChange) => void): () => void;
  /** Remote clients only: the host window's theme preference and UI language. */
  readHostDisplayPreferences?(): Promise<HostDisplayPreferences | null>;
  readActivityRailPins(): Promise<ActivityRailState | null>;
  /** Only Electron seeds a missing shared value from its existing local pins. */
  updateActivityRailPins(pins: string[], initializeIfMissing?: boolean): Promise<ActivityRailState>;
  /** Tells every change of the pins or of the layout beside them. */
  subscribeActivityRailPins(listener: (state: ActivityRailState) => void): () => void;
  /** Saves the layout, made from the rail of `revision`, and in the same write the pins an older client reads. */
  updateActivityRailLayout?(layout: ActivityRailLayout, revision: number): Promise<ActivityRailWrite>;
  /** Whether the connected core takes `updateActivityRailLayout`. */
  activityRailMovesAll?(): Promise<boolean>;
  /** Fire-and-forget: tell every window and paired client the provider model list changed. */
  notifyProviderModelsChanged(origin: string): void;
  subscribeProviderModelsChanged(listener: (change: ProviderModelsChange) => void): () => void;
  getZoomFactor(): Promise<number>;
  setZoomFactor(factor: number): Promise<number>;
  onZoomFactorChanged(listener: (factor: number) => void): () => void;
  /** Desktop host only: the user clicked a "task finished" OS notification. */
  onNotificationOpenSession?(listener: (sessionId: string) => void): () => void;
  /** Desktop host only: the OS handed this app a `mixdog://session/<id>` link. */
  onSessionLinkOpen?(listener: (sessionId: string) => void): () => void;
  /** Agent browser bridge (desktop host only): retain the owning session's
   *  Browser surface and optionally reveal its dock for a foreground call. */
  onBrowserOpenRequested?(listener: (request: DesktopBrowserOpenRequest) => void): () => void;
  /** Agent `terminal` tool: adopt the session's running terminal tabs quietly
   *  without opening the dock or switching tabs. */
  onTerminalRunRequested?(listener: (request: DesktopTerminalRunRequest) => void): () => void;
  /** Agent `visualize` tool (desktop host only): a session's side-panel tabs
   *  changed, a reveal was asked for, or a web URL goes to the browser panel. */
  onVisualizeChanged?(listener: (event: DesktopVisualizeEvent) => void): () => void;
  /** Every session's visualize tabs, for a renderer that (re)loads. */
  visualizeState?(): Promise<VisualizeSessionState[]>;
  /** The user picked or closed a visualize tab (or exported it, or picked
   *  an entry of the session's list); an export answers with where it went. */
  visualizeCommand?(command: DesktopVisualizeTabCommand): Promise<VisualizeCommandResult | void>;
  /** The source text of a displayed visualize pane (an HTML file; the host
   *  caps it), for the panel's source view. */
  visualizePaneText?(sessionId: string, tabId: string, index: number): Promise<VisualizePaneText>;
  /** The live file a displayed visualize pane shows, in this PC's default
   *  app, with the editor's launch confirmation. */
  visualizeOpenFile?(
    sessionId: string,
    tabId: string,
    index: number,
    confirmedPath?: string
  ): Promise<void | FileLaunchConfirmation>;
  /** Paired web app only: one visualize pane's content, fetched over the
   *  encrypted RPC lane (pane URLs name the host's loopback servers). */
  visualizePaneSource?(
    sessionId: string,
    tabId: string,
    index: number,
    /** A media pane it must download (no media lane) before it shows. */
    download?: PreviewDownloadOptions
  ): Promise<VisualizePaneSource>;
  /** Paired web app only: the source of an inline pane its snapshot left
   *  out (`inline.deferred`), read when the pane is shown. */
  visualizePaneInline?(sessionId: string, tabId: string, index: number): Promise<VisualizeInlineContent>;
  /** Paired web app only: a PDF or Office pane rasterized to page images
   *  (a phone cannot show a PDF in a frame). */
  visualizePanePages?(
    sessionId: string,
    tabId: string,
    index: number,
    options: { pages: number[]; maxWidth?: number }
  ): Promise<DesktopDocumentPreviewPages>;
  /** Paired web app only: render displayed pane `pane` as PNG / PDF on the
   *  host and answer with the download source this device redeems. */
  visualizeExport?(
    sessionId: string,
    tabId: string,
    format: 'png' | 'pdf',
    pane: number
  ): Promise<VisualizeRemoteExport>;
  /** Desktop only: run the feedback page script (Comment pins, `data-choice`
   *  picks) in a visualize tab's loaded HTML panes. */
  visualizeFeedbackAttach?(sessionId: string, tabId: string): Promise<void>;
  /** Desktop only: base64 PNG of an area of this window (CSS px), a pin's crop. */
  visualizeCaptureRect?(rect: { x: number; y: number; width: number; height: number }): Promise<string>;
  /** Desktop window: whether anything in this window is heard now. */
  visualizeSounding?(): Promise<boolean>;
  /** Desktop only: spend one real user gesture main saw inside this pane on
   *  a `data-choice` pick; false when there is none. */
  visualizeConsumeGesture?(target: { sessionId: string; tabId: string; pane: number }): Promise<boolean>;
  /** Desktop only: the visualize side panel's content size (CSS px), so the
   *  agent's off-screen `inspect` / `check` lay pages out at it. */
  visualizePanelSize?(size: { width: number; height: number }): Promise<void>;
  /** Runtime unload frees pixels but retains the session's dock selection. */
  onBrowserSessionReleased?(listener: (sessionId: string, reason?: 'unloaded' | 'gone') => void): () => void;
  /** Bind one persistent guest to its owning conversation session. */
  browserSetActiveGuest?(
    sessionId: string,
    webContentsId: number,
    active: boolean,
    pixels?: boolean,
    pane?: string
  ): Promise<void>;
  /** Pane `pane` (unique per activation) started (`true`) or stopped reading
   *  the session's pages. */
  browserPanelShown?(sessionId: string, shown: boolean, pane: string): Promise<void>;
  /** Free the page behind a closed main-workspace browser tab. */
  browserReleasePage?(pageId: string): Promise<void>;
  browserPageFrame?(
    sessionId: string,
    previousFrameId?: string,
    canvasId?: string
  ): Promise<DesktopBrowserPageFrame | DesktopBrowserPageResample>;
  browserPresentTexture?(sessionId: string, textureId: string, canvasId: string): void;
  browserDiscardTexture?(sessionId: string, canvasId: string): void;
  browserPageControl?(
    sessionId: string,
    input: DesktopBrowserPageControl
  ): Promise<DesktopBrowserTabControlResult | void>;
  /** Page facts without pixels, while the page is natively presented. */
  browserPageMetadata?(sessionId: string): Promise<DesktopBrowserPageFrame>;
  /** Present the session's page natively over `rect` (CSS pixels of this
   *  window), or park it with null. `enabled` is false when the host does not
   *  present pages natively; the pane then keeps its pixel display. */
  browserPresentNative?(
    sessionId: string,
    rect: { x: number; y: number; width: number; height: number } | null,
    /** `focus`: the page takes the keyboard. `over`: the views over the page (shared/browser-over-page.ts). */
    placement?: { focus?: boolean; over?: OverPagePlace[] }
  ): Promise<{
    enabled: boolean;
    shown: boolean;
    /** The page that left the window had the keyboard. */
    focused?: boolean;
  }>;
  /** The session's page, if it is in element fullscreen, gives the window back. */
  browserLeaveFullscreen?(sessionId: string): Promise<void>;
  /** Apply pane-owned device emulation to the exact visible Browser guest. */
  browserConfigureGuestViewport?(
    sessionId: string,
    webContentsId: number,
    config: DesktopBrowserViewportConfig
  ): Promise<void>;
  /** The visible guest's device metrics changed — by the pane's own picker or
   *  by the agent's emulate command. `viewport` is null when metrics were
   *  cleared. The pane draws a centered device frame at this size. */
  onBrowserGuestViewportChanged?(listener: (change: DesktopBrowserGuestViewportChange) => void): () => void;
  /** A phone started or stopped viewing a session's guest through the relay.
   *  A guest parked off-window produces no frames, so its capture hangs; the
   *  renderer keeps a remotely viewed guest inside the window while active. */
  onBrowserRemoteViewerChanged?(listener: (change: DesktopBrowserRemoteViewerChange) => void): () => void;
  /** A session's shown page entered or left element fullscreen; the window is
   *  fullscreen meanwhile and the pane fills it. */
  onBrowserFullscreenChanged?(listener: (change: DesktopBrowserFullscreenChange) => void): () => void;
  /** A drag over a page shown in this window (shared/browser-drag.ts). */
  onBrowserPageDrag?(listener: (drag: BrowserPageDrag) => void): () => void;
  /** A shortcut taken from a page shown in this window (shared/browser-page-key.ts). */
  onBrowserPageKey?(listener: (key: BrowserPageKey) => void): () => void;
  /** A Browser Use submit/post/upload awaiting this person's one-time answer
   *  (shown as an in-app card), or `closed` once it is answered or expired. */
  onBrowserApproval?(
    listener: (
      prompt:
        | { id: string; closed: true }
        /** The person chose "always allow" but it could not be saved: it ran once. */
        | { id: string; saveFailed: true }
        | {
            id: string;
            closed?: false;
            action: string;
            url: string;
            sessionId: string;
            /** The top-level chat the card docks in (a sub-agent's root chat). */
            surfaceSessionId?: string;
            /** The bot whose own chat asks (its face on the card); '' otherwise. */
            agentId?: string;
            /** The asking bot's or session's name; '' when it could not be resolved. */
            requester: string;
            target: string;
            /** Structured step summaries localized by the UI in all 11 locales. */
            steps?: Array<{
              verb:
                | 'fill'
                | 'select'
                | 'click'
                | 'press'
                | 'upload'
                | 'hover'
                | 'scroll'
                | 'read'
                | 'navigate'
                | 'other';
              action?: string;
              label: string;
              fallback: 'control' | 'field';
              key?: string;
              value?: string;
              masked?: boolean;
              submit?: boolean;
              lowRisk?: boolean;
            }>;
            /** Masked raw step list (refs/selectors) shown behind "Show details". */
            details?: string;
            /** Page title for the plate header. */
            pageTitle?: string;
            /** Page favicon data URL for the plate header. */
            favicon?: string;
            /** Ask-time page snapshot with optional target bounding box. */
            snapshot?: {
              dataUrl: string;
              width: number;
              height: number;
              targetBox?: { x: number; y: number; width: number; height: number };
            };
            /** Click-only submit form field/value rows (secrets masked). */
            formFields?: Array<{ label: string; value: string; masked?: boolean }>;
            /** The text the step sends (secrets redacted, line breaks kept), whole unless `sendTextOmitted`. */
            sendText?: string;
            /** Characters that are sent but left out of `sendText`. */
            sendTextOmitted?: number;
            /** The step may send a text the card has none of. */
            sendTextUnread?: boolean;
            /** The person may change it before allowing. */
            sendTextEditable?: boolean;
            paths: string[];
            /** Upload or cross-site receiver info: the page's origin, the origin of
             *  the receiving site/frame/form ('' = not confirmed), and each file
             *  (`outside`: beyond the session's working directory and Downloads). */
            origin?: string;
            receiverOrigin?: string;
            files?: Array<{ name: string; path: string; size: number; outside: boolean; thumbnail?: string }>;
            /** Set when a standing "always allow" may be recorded for this bot;
             *  null = it only asks once. */
            remember: { kinds: Array<'submit' | 'post' | 'upload' | 'confirm'>; session?: true } | null;
            /** The step commits payment details: asks once with payment wording. */
            payment?: true;
          }
    ) => void
  ): () => void;
  /** A paired device only: the sessions with a Browser Use approval waiting on
   *  the host, now and after each change (marks unsubscribed chats until opened). */
  onBrowserApprovalSessions?(listener: (sessionIds: string[]) => void): () => void;
  /** `reason`: a denial's note for the asking agent (what to do instead); `sendText`: the text the person changed on the card. */
  browserApprovalDecide?(
    id: string,
    decision: 'once' | 'session' | 'always' | 'deny',
    reason?: string,
    sendText?: string
  ): Promise<void>;
  browserProfileImportSources?(): Promise<DesktopBrowserImportSource[]>;
  browserProfileImportStart?(request: DesktopBrowserImportRequest): Promise<DesktopBrowserImportResult>;
  onBrowserProfileImportProgress?(listener: (progress: DesktopBrowserImportProgress) => void): () => void;
  /** Automatic cookie import from Chrome (this PC only; absent in a paired remote client). */
  browserCookieAutoImportStatus?(): Promise<DesktopCookieAutoImportStatus>;
  browserCookieAutoImportConfigure?(request: DesktopCookieAutoImportRequest): Promise<DesktopCookieAutoImportStatus>;
  browserCookieAutoImportForgetKey?(): Promise<DesktopCookieAutoImportStatus>;
  browserHistorySearch?(query: string): Promise<DesktopBrowserHistoryEntry[]>;
  /** Current session's Browser Use page only. Passwords never cross this API. */
  browserCredentialSuggestions?(sessionId: string): Promise<DesktopBrowserCredentialSuggestion[]>;
  /** `fillId`: a login takeover card's binding, so the login goes only into
   *  the page that takeover was bound to (desktop only). */
  browserCredentialFill?(
    sessionId: string,
    credentialId: string,
    fillId?: string
  ): Promise<DesktopBrowserCredentialFillResult>;
  /** "로그인 유지 중인 사이트": site names and cookie counts, never values. */
  browserSignedInSites?(): Promise<DesktopBrowserSignedInSite[]>;
  /** 로그아웃: that site's cookies and page storage. */
  browserSignOutSite?(site: string): Promise<number>;
  /** 전체 지우기: every sign-in, all site storage and the data imported from Chrome. */
  browserClearSignIns?(): Promise<void>;
  /** 설정 › 인증 관리: the saved logins, with no passwords or authenticator keys. */
  browserVaultLogins?(): Promise<DesktopVaultLogin[]>;
  /** Add (no id) or edit (id) a saved login. Passwords and keys flow in only. */
  browserVaultSave?(input: DesktopVaultLoginInput): Promise<void>;
  /** Delete a saved login by id. */
  browserVaultDelete?(id: string): Promise<boolean>;
  /** 설정 › 인증 관리: which identity provider (and account, when known) each
   *  site was last signed in with through Browser Use. */
  browserLinkedSignIns?(): Promise<DesktopLinkedSignIn[]>;
  /** Forget one linked sign-in by id. */
  browserLinkedSignInDelete?(id: string): Promise<boolean>;
  /** Shows the agent's own page of sign-in takeover `id` in this conversation's browser panel, reopening or reloading its
   *  address when the tab is gone. */
  browserTakeoverOpen?(sessionId: string, id: string): Promise<DesktopBrowserTakeoverOpenResult>;
  onBrowserTakeoverState?(listener: (state: DesktopBrowserTakeoverState) => void): () => void;
  /** What the in-app browser saw of `url` (or of its site), or null.
   *  `preview`: a page card asks, so a missing thumbnail is fetched from the
   *  page's own preview and announced through onBrowserPageIdentityChanged. */
  browserPageIdentity?(url: string, options?: { preview?: boolean }): Promise<DesktopBrowserPageIdentity | null>;
  /** Identity facts changed for pages of `origin`. */
  onBrowserPageIdentityChanged?(listener: (origin: string) => void): () => void;
  /** Paired web app live view of the desktop's current Browser Use guest,
   * preserving its cookies and agent-visible page. Options start or renew the
   * session's pushed frame stream (renew within 2s while shown; the desktop
   * stops a stream not renewed for 4s); null stops it. */
  remoteBrowserStream?(sessionId: string, options: DesktopRemoteBrowserStreamOptions | null): Promise<void>;
  /** Acknowledge a displayed frame so the desktop sends the newest next one. */
  remoteBrowserStreamAck?(sessionId: string, seq: number): void;
  onRemoteBrowserFrame?(listener: (frame: DesktopRemoteBrowserStreamFrame) => void): () => void;
  remoteBrowserControl?(
    sessionId: string,
    input: DesktopRemoteBrowserControl
  ): Promise<DesktopBrowserTabControlResult | void>;
  /** Paired web app: the current host advertised `browserDrive` and takes the
   *  `viewport` control (the streamed page renders at the phone's size). */
  readonly remoteBrowserDrive?: boolean;
  /** Paired web app: the current host advertised `browserSessionTabs`, so a
   *  conversation browser's tabs arrive in its frames and `new-tab`,
   *  `select-tab` and `close-tab` controls are accepted. */
  readonly remoteBrowserSessionTabs?: boolean;
  /** Paired web app: the current host advertised `termSizeOwner` and honors
   *  the phone size-owner claim/release on `termResize`. Absent/false on an
   *  older host, where the phone sends plain fit resizes only. */
  readonly remoteTermSizeOwner?: boolean;
  /** Paired web app: the current host did not advertise `approvalInstead`, so a hand-over card takes no typed answer.
   *  Absent on this desktop, whose host always takes one. */
  readonly remoteInsteadRefused?: boolean;
  /** Paired web app: whether the current host advertised `usageRequests` and
   *  serves `getUsageRequests`. Absent on this desktop, whose host always does. */
  readonly remoteUsageRequests?: boolean;
  /** Paired web app, host advertising `browserParity` only (absent otherwise,
   *  as are the history, saved-login and profile-import members above):
   *  the main-workspace browser tabs. `watch` starts or stops pushes to
   *  onRemoteBrowserTabs and, when starting, answers the current list. */
  remoteBrowserTabs?(watch: boolean): Promise<DesktopRemoteBrowserTab[]>;
  remoteBrowserOpenTab?(url: string): Promise<DesktopRemoteBrowserTab>;
  remoteBrowserCloseTab?(id: string): Promise<void>;
  onRemoteBrowserTabs?(listener: (tabs: DesktopRemoteBrowserTab[]) => void): () => void;
  /** systemPreference keeps DWM on 'system' so OS theme tracking survives. */
  applyTitleBarTheme(theme: string, systemPreference?: boolean): Promise<void>;
  /** Scrim-composited WCO caption colors while a fullscreen modal is open;
   *  null restores the theme band. */
  setTitleBarDim(dim: { color: string; symbolColor: string } | null): Promise<void>;
  /** Installed font families of THIS computer (Settings → Appearance); empty
   *  when the OS listing fails. Desktop app only. */
  listSystemFonts?(): Promise<string[]>;
  invokeCapability<T = unknown>(
    request: DesktopCapabilityRequest,
    options?: { signal?: AbortSignal }
  ): Promise<DesktopCapabilityResult<T>>;
  readCapabilities(requests: DesktopCapabilityReadRequest[]): Promise<DesktopCapabilityReadResult[]>;
  /** Direct URL for one media asset/rendition, or '' when this host has no
   *  media transport. Gallery bytes ride THIS url (cacheable, range-able),
   *  never the RPC lane. */
  mediaUrl?(assetId: string, variant?: string): string;
  quit(): Promise<void>;
}

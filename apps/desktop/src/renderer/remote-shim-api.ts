// The DesktopApi surface of a browser: each method forwards over the relay
// socket (or degrades to a browser equivalent).
import type { DesktopApi, DesktopCapabilityRequest, DesktopCapabilityResult } from '../shared/contract';
import type { ProjectRecoveryRequest } from '../shared/project-recovery';
import {
  FILE_DOWNLOAD_REMOTE_METHODS,
  FileDownloadError,
  type FileDownloadApi,
  type FileDownloadChunk,
  type FileDownloadFinished,
  type FileDownloadGrant,
  type FileDownloadTransfer,
} from '../shared/file-downloads';
import { browserProfile, newBrowserId } from './remote-browser-identity';
import { LEGACY_HOST_FALLBACKS, REMOTE_BROWSER_FALLBACKS, probeNativeExternalOpen } from './remote-browser-fallbacks';
import { recoverableCreation } from './recoverable-creation';
import type { SendAttempt, SendLink } from './remote-shim-call-watch';
import { roomIdOfSession } from '../shared/core-src/runtime/agent/orchestrator/session/agent-room.mjs';
import {
  REMOTE_VISUALIZE_LANE,
  VISUALIZE_PANELS_EVENT,
  type VisualizeCommandResult,
  type VisualizeSessionState,
} from '../shared/visualize';
import { REMOTE_CONNECTION_READY_EVENT } from './remote-connection-state';
import { createRemotePreviewApi, readRemoteVisualizePane, readRemoteVisualizePaneText } from './remote-file-preview';
import { storedGrantSources, withFileGrantRefresh } from './remote-file-grant-refresh';
import { openRemoteExternalLink } from './remote-external-link';
import { detachTerminal } from './remote-protocol-terminal';
import { mediaLaneSupported, remoteMediaLaneUrl } from './remote-media-lane';
import { VISIBLE_SESSIONS_STORAGE_KEY, MAX_RESTORED_VISIBLE_SESSIONS } from './remote-shim-state';
import type { RemoteShimContext } from './remote-shim-state';
import { refuseOverStoredView } from './stored-view-refusal';
import {
  REMOTE_WEBRTC_SCREEN_DISPLAYS_METHOD,
  REMOTE_WEBRTC_SIGNAL_METHOD,
  REMOTE_WEBRTC_VERSION,
} from '../shared/remote-webrtc';
import type { RemoteWebrtcBridge } from './remote-webrtc-bridge';

type GatedKey =
  | 'previewProjectFile'
  | 'captureFileSnapshot'
  | 'localPageSource'
  | 'localPageUrl'
  | 'githubCliLoginOpenBrowser'
  | 'ghPrList'
  | 'ghPrDefaultBranch'
  | 'ghPrCreate'
  | 'ghPrView'
  | 'ghPrCheckout'
  | 'ghPrMerge'
  | 'ghPrDiff';

type BrowserGatedKey =
  | 'remoteBrowserTabs'
  | 'remoteBrowserOpenTab'
  | 'remoteBrowserCloseTab'
  | 'onRemoteBrowserTabs'
  | 'browserPageIdentity'
  | 'onBrowserPageIdentityChanged'
  | 'browserHistorySearch'
  | 'browserCredentialSuggestions'
  | 'browserCredentialFill'
  | 'browserProfileImportSources'
  | 'browserProfileImportStart'
  | 'onBrowserProfileImportProgress';

/** Adds `listener` to a host-event set; the returned function removes it. */
const listenOn = <T>(listeners: Set<T>, listener: T): (() => void) => {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
};

const prefetchTrailing = (readTraceId: string | undefined, retry: boolean): unknown[] => {
  if (retry) return [readTraceId, { retry: true }];
  return readTraceId ? [readTraceId] : [];
};

export const createRemoteApi = (ctx: RemoteShimContext): DesktopApi => {
  const {
    stateListeners,
    sessionsCatalog,
    agentsCatalog,
    sessionInbox,
    termListeners,
    termSizeOwnerListeners,
    folderChangeListeners,
    lspDiagnosticsListeners,
    lspStatusListeners,
    currentToken,
    laneSubscription,
    call: relayCall,
    readCatalog,
    fire,
  } = ctx;
  probeNativeExternalOpen();
  // A linked file's grant that ended under a held token is granted again once;
  // the records survive a reload in this device's pairing storage.
  const relayRead = <T>(method: string, params?: unknown[], signal?: AbortSignal): Promise<T> =>
    relayCall<T>(method, params, undefined, signal);
  const call = ctx.pairingKeys?.fileGrants
    ? withFileGrantRefresh(relayRead, storedGrantSources(localStorage, ctx.pairingKeys.fileGrants))
    : withFileGrantRefresh(relayRead);
  // An attempt of a send goes to the router with what binds it; a send carries no file grant to refresh.
  const sendAttempt = <T>(
    method: string,
    params: unknown[],
    attempt: SendAttempt | undefined,
    link?: SendLink
  ): Promise<T> => {
    if (attempt) (link ?? attempt.link)?.pending?.(attempt.over);
    return attempt ? relayCall<T>(method, params, attempt) : call<T>(method, params);
  };
  const parity = (): boolean => ctx.peerRemoteParity === true;
  // A host's selection validator rejects keys it does not know, so each host
  // gets the key it advertised: `effortAuto`, the older `autoEffort`, or neither.
  const routeAutoEffort = (): boolean => ctx.peerRouteEffortAuto === true || ctx.peerRouteAutoEffort === true;
  // Applied at every depth: fallback entries and the routes inside a
  // capability request carry the same key.
  const hostRouteKeys = (value: unknown): unknown => {
    if (Array.isArray(value)) return value.map(hostRouteKeys);
    if (!value || Object.getPrototypeOf(value) !== Object.prototype) return value;
    const { effortAuto, autoEffort, ...rest } = value as Record<string, unknown>;
    const next: Record<string, unknown> = {};
    for (const [key, entry] of Object.entries(rest)) next[key] = hostRouteKeys(entry);
    const legacy = typeof effortAuto === 'boolean' ? effortAuto : autoEffort;
    if (ctx.peerRouteAutoEffort === true && typeof legacy === 'boolean') next.autoEffort = legacy;
    return next;
  };
  const hostSelection = <T>(selection: T): T =>
    ctx.peerRouteEffortAuto === true ? selection : (hostRouteKeys(selection) as T);
  // The worker can only answer same-origin requests.
  const laneUrl = (assetId: string, variant?: string, version?: string): string => {
    const base = ctx.serverBase || location.origin;
    return remoteMediaLaneUrl({
      base,
      token: currentToken() || null,
      sid: ctx.mediaSid,
      supported: base === location.origin && mediaLaneSupported(ctx.peerMediaE2ee),
      assetId,
      variant,
      version,
    });
  };
  // Host file downloads: thin RPC stubs (the UI and sinks build on them). A
  // host that did not advertise `fileDownloads` refuses as `host-too-old`
  // instead of answering `unknown method`.
  const downloadCall = <T>(method: string, params: unknown[], signal?: AbortSignal): Promise<T> =>
    ctx.peerFileDownloads === true
      ? call<T>(method, params, signal)
      : Promise.reject(new FileDownloadError('host-too-old', 'Update Mixdog on the PC to download its files.'));
  const fileDownloads: FileDownloadApi = {
    available: () => ctx.peerFileDownloads === true,
    authorize: (request) => downloadCall<FileDownloadGrant>(FILE_DOWNLOAD_REMOTE_METHODS.authorize, [request]),
    begin: (grantId) => downloadCall<FileDownloadTransfer>(FILE_DOWNLOAD_REMOTE_METHODS.begin, [grantId]),
    readRange: (transferId, offset, length, version, signal) =>
      downloadCall<FileDownloadChunk>(
        FILE_DOWNLOAD_REMOTE_METHODS.range,
        [transferId, offset, length, version],
        signal
      ),
    finish: (transferId) => downloadCall<FileDownloadFinished>(FILE_DOWNLOAD_REMOTE_METHODS.finish, [transferId]),
    abort: (id) => downloadCall<boolean>(FILE_DOWNLOAD_REMOTE_METHODS.abort, [id]),
  };
  const visualizeServed = async (): Promise<void> => {
    await ctx.connect();
    if (!ctx.peerVisualize) throw new Error('This desktop does not serve the visualize panel to remote devices.');
  };
  let visualizePanels: string[] = [];
  const reportVisualizePanels = (): void => {
    ctx.visualizePanelIds = visualizePanels;
    ctx.phone.refreshScreen();
  };
  if (typeof window !== 'undefined') {
    window.addEventListener(VISUALIZE_PANELS_EVENT, (event) => {
      const detail = (event as CustomEvent<unknown>).detail;
      visualizePanels = Array.isArray(detail) ? detail.filter((id): id is string => typeof id === 'string') : [];
      reportVisualizePanels();
    });
    window.addEventListener(REMOTE_CONNECTION_READY_EVENT, () => {
      if (visualizePanels.length) reportVisualizePanels();
    });
  }
  const api: Omit<DesktopApi, GatedKey> = {
    // Desktop-only OS integrations become inert or degrade to browser
    // equivalents (remote-browser-fallbacks.ts); everything below forwards over
    // the relay socket.
    ...REMOTE_BROWSER_FALLBACKS,
    // A loopback address names the PC: its browser shows it, streamed here.
    openExternal: (url) =>
      openRemoteExternalLink(url, {
        sessionId: () => ctx.lastVisibleSessionIds?.[0],
        ...(ctx.peerBrowserParity === true ? { openHostTab: (target) => call('browserRemoteTabOpen', [target]) } : {}),
        openHere: REMOTE_BROWSER_FALLBACKS.openExternal,
      }),
    submitFeedback: (input) => call('submitFeedback', [input]),
    // Web Push: the desktop mints the key, this browser subscribes with it and
    // sends the endpoint straight back through the encrypted socket, so the
    // relay never learns which device asked to be notified.
    pushPublicKey: () => call<string>('pushPublicKey'),
    registerPushSubscription: async (input) => {
      const profile = await browserProfile();
      return await call<boolean>('registerPushSubscription', [
        {
          ...input,
          clientId: ctx.browserId,
          label: [profile.browser, profile.platform].filter(Boolean).join(' · '),
        },
      ]);
    },
    removePushSubscription: (endpoint) => call<boolean>('removePushSubscription', [endpoint]),
    startProject: (projectPath) => call('startProject', [projectPath]),
    startProjectTask: (projectPath) => call('startProjectTask', [projectPath]),
    startTask: () => call('startTask'),
    listProjects: () => call('listProjects'),
    addProject: (projectPath) => call('addProject', [projectPath]),
    remoteBrowserStream: (sessionId, options) => call('browserRemoteStream', [sessionId, options]),
    remoteBrowserStreamAck: (sessionId, seq) => fire('browserRemoteStreamAck', [sessionId, seq]),
    onRemoteBrowserFrame: (listener) => listenOn(ctx.remoteBrowserFrameListeners, listener),
    onBrowserOpenRequested: (listener) => listenOn(ctx.browserOpenListeners, listener),
    // The agent ran a command in a session terminal on the PC: open that tab here too.
    onTerminalRunRequested: (listener) => listenOn(ctx.terminalRunListeners, listener),
    remoteBrowserControl: (sessionId, input) => call('browserRemoteControl', [sessionId, input]),
    renameProject: (projectPath, alias) => call('renameProject', [projectPath, alias]),
    removeProject: (projectPath) => call('removeProject', [projectPath]),
    listProjectDir: (projectPath, relDir) => call('listProjectDir', [projectPath, relDir]),
    readProjectFile: (projectPath, relPath, accessToken) =>
      call('readProjectFile', [projectPath, relPath, accessToken ?? null]),
    statProjectFile: (projectPath, relPath, accessToken) =>
      call('statProjectFile', [projectPath, relPath, accessToken ?? null]),
    // No previewDocumentFile here on purpose: its answer is an Electron
    // protocol URL, which resolves to nothing in a browser. Pages are what a
    // phone can actually display, and they ride the encrypted lane.
    previewDocumentPages: (projectPath, relPath, accessToken, options) =>
      call('previewDocumentPages', [projectPath, relPath, accessToken ?? null, options ?? null]),
    writeProjectFile: (projectPath, relPath, content, expectedContent, accessToken, encoding) =>
      call('writeProjectFile', [projectPath, relPath, content, expectedContent, accessToken ?? null, encoding ?? null]),
    createProjectEntry: (projectPath, relDir, name, dir) =>
      call('createProjectEntry', [projectPath, relDir, name, dir === true]),
    renameProjectEntry: (projectPath, relPath, newName) => call('renameProjectEntry', [projectPath, relPath, newName]),
    moveProjectEntry: (projectPath, relPath, targetDirRel) =>
      call('moveProjectEntry', [projectPath, relPath, targetDirRel]),
    copyProjectEntry: (projectPath, relPath, targetDirRel) =>
      call('copyProjectEntry', [projectPath, relPath, targetDirRel]),
    readEditorSettings: (projectPath, relPath, workspaceFile) =>
      call('readEditorSettings', [projectPath, relPath, workspaceFile ?? null]),
    readEditorBackup: (projectPath, relPath, accessToken) =>
      call('readEditorBackup', [projectPath, relPath, accessToken ?? null]),
    writeEditorBackup: (projectPath, relPath, content, expectedContent, accessToken) =>
      call('writeEditorBackup', [projectPath, relPath, content, expectedContent, accessToken ?? null]),
    deleteEditorBackup: (projectPath, relPath, accessToken) =>
      call('deleteEditorBackup', [projectPath, relPath, accessToken ?? null]),
    codeGraphQuery: (projectPath, mode, query) => call('codeGraphQuery', [projectPath, mode, query]),
    searchWorkspaceText: (projectPath, options) => call('searchWorkspaceText', [projectPath, options]),
    replaceWorkspaceText: (projectPath, options, replacement, relPaths) =>
      call('replaceWorkspaceText', [projectPath, options, replacement, relPaths ?? null]),
    lspDocument: (input) => call('lspDocument', [input]),
    lspRequest: (input) => call('lspRequest', [input]),
    lspApplyWorkspaceEdit: (projectPath, writes) => call('lspApplyWorkspaceEdit', [projectPath, writes]),
    subscribeLspDiagnostics: (listener) => laneSubscription('editor', lspDiagnosticsListeners, listener),
    subscribeLspStatus: (listener) => laneSubscription('editor', lspStatusListeners, listener),
    folderWatch: (dir, recursive) => call('folderWatch', [dir, recursive === true]),
    folderUnwatch: (dir, recursive) => call('folderUnwatch', [dir, recursive === true]),
    subscribeFolderChanges: (listener) => laneSubscription('files', folderChangeListeners, listener),
    // Previews ride the encrypted RPC lane as ranged reads (the HTTP media
    // lane is disabled): blob: URLs for media, a srcdoc document for pages.
    resolveLocalPaths: (paths, sessionId) => call('resolveLocalPaths', sessionId ? [paths, sessionId] : [paths]),
    readLocalFile: (path) => call('readLocalFile', [path]),
    readStoredFile: (ref, size) => call<string | null>('readStoredFile', [ref, size]),
    fileDownloads,
    openSessionAttachment: (sessionId, attachmentId) => call('attachmentOpen', [sessionId, attachmentId]),
    readAttachmentThumbnail: (attachmentRef) => call<string | null>('readAttachmentThumbnail', [attachmentRef]),
    listSessions: () => readCatalog(sessionsCatalog, 'listSessions'),
    markSessionRead: (sessionId, messageCount, consumedUnread) =>
      call<boolean>('markSessionRead', [sessionId, messageCount, consumedUnread]),
    subscribeSessions: (listener) => sessionsCatalog.subscribe(listener),
    subscribeSessionDeleted: (listener) => {
      const off = listenOn(ctx.sessionDeletedListeners, listener);
      // After the mount this listener is part of: what closes the tab listens by then.
      queueMicrotask(() => {
        for (const sessionId of ctx.untoldDeletions) {
          if (!ctx.sessionDeletedListeners.has(listener)) return;
          ctx.untoldDeletions.delete(sessionId);
          listener(sessionId);
        }
      });
      return off;
    },
    listAgentPool: () => readCatalog(agentsCatalog, 'listAgentPool'),
    searchSessionContent: (query) => call('searchSessionContent', [query]),
    subscribeAgentPool: (listener) => agentsCatalog.subscribe(listener),
    renameSession: (sessionId, title) => call('renameSession', [sessionId, title]),
    continueSessionInModel: (sessionId, route) => call('continueSessionInModel', [sessionId, hostSelection(route)]),
    scheduleQuotaResume: (sessionId) => call('scheduleQuotaResume', [sessionId]),
    cancelQuotaResume: (sessionId) => call('cancelQuotaResume', [sessionId]),
    stopShellJob: (sessionId, taskId) => call('stopShellJob', [sessionId, taskId]),
    releaseShellJob: (sessionId, taskId) => call('releaseShellJob', [sessionId, taskId]),
    readShellJobOutput: (sessionId, taskId, offset, waitMs) => {
      if (waitMs !== undefined) return call('readShellJobOutput', [sessionId, taskId, offset, waitMs]);
      if (offset !== undefined) return call('readShellJobOutput', [sessionId, taskId, offset]);
      return call('readShellJobOutput', [sessionId, taskId]);
    },
    answerShellPrompt: (promptId, text) => call('answerShellPrompt', [promptId, text]),
    actOnShellPrompt: (promptId, action) => call('actOnShellPrompt', [promptId, action]),
    getQuotaAutoResume: () => call('getQuotaAutoResume', []),
    viewerDevice: () => call('viewerDevice', []),
    getTaskWorkspace: () => call('getTaskWorkspace', []),
    readTranscriptItem: (sessionId, itemId, replayToken) =>
      call('readTranscriptItem', replayToken === undefined ? [sessionId, itemId] : [sessionId, itemId, replayToken]),
    setQuotaAutoResume: (enabled) => call('setQuotaAutoResume', [enabled]),
    setSessionArchived: (sessionId: string, archived: boolean) => call('setSessionArchived', [sessionId, archived]),
    openAgentHome: (agentId: string) => call('openAgentHome', [agentId]),
    resetAgentHome: (agentId: string) => call('resetAgentHome', [agentId]),
    agentRoomAction: (action: string, args: unknown[]) => call('agentRoomAction', [action, args]),
    setSessionFavorite: (sessionId: string, favorite: boolean) => call('setSessionFavorite', [sessionId, favorite]),
    setSessionProject: (sessionId: string, projectPath: string) => call('setSessionProject', [sessionId, projectPath]),
    deleteSession: (sessionId) => call('deleteSession', [sessionId]),
    // Cold session lanes fill through a host-side read; the replay frame
    // arrives on the broadcast sessionState event like any live push.
    prefetchSession: (sessionId, transcriptItemLimit, readTraceId, options) =>
      call<boolean>('prefetchSession', [
        sessionId,
        transcriptItemLimit,
        // The user's Retry keeps its place as the fourth argument, trace or not.
        ...prefetchTrailing(readTraceId, options?.retry === true),
      ]),
    // A refused approval answer: the phone publishes its own client's current projection (not a resume from its cursor).
    resyncSessionState: (sessionId, options) =>
      options?.fresh ? call<boolean>('refreshSessionState', [sessionId]) : undefined,
    // Older history by position; a host that predates it rejects the call and
    // the page falls back to growing its window.
    readTranscriptHistory: (sessionId, request) => call('readTranscriptHistory', [sessionId, request]),
    // The window the core holds of a positioned transcript follows the reader; its rows arrive as the session's state.
    moveTranscriptWindow: (sessionId, move) => call<boolean>('moveTranscriptWindow', [sessionId, move]),
    listRewindTargets: (sessionId, options) => call('listRewindTargets', [sessionId, options ?? {}]),
    previewUndo: (sessionId, position) => call('previewUndo', [sessionId, position]),
    undoToPoint: (sessionId, request) => call('undoToPoint', [sessionId, request]),
    abandonUndo: (sessionId, opId) => call('abandonUndo', [sessionId, opId]),
    repairSession: (sessionId) => call('repairSession', [sessionId]),
    // What this page paints, apart from the delivery subscription below: the
    // desktop holds a notification back only for a session named here.
    reportScreenSessions: (sessionIds) => {
      ctx.lastScreenSessionIds = [...sessionIds];
      ctx.phone.refreshScreen();
    },
    setVisibleSessions: (sessionIds) => {
      const requested = [...sessionIds];
      ctx.lastVisibleSessionIds = requested;
      try {
        localStorage.setItem(
          VISIBLE_SESSIONS_STORAGE_KEY,
          JSON.stringify(ctx.lastVisibleSessionIds.slice(0, MAX_RESTORED_VISIBLE_SESSIONS))
        );
      } catch {
        /* the next launch simply waits for React, as before */
      }
      // The page takes a session it now shows as current only from a state published after it was named
      // (session-lane-store.ts `liveSessionIds`). A thread the first sync already restored brings no new frame,
      // so its pane would wait out the read watch; its held state is published again instead.
      for (const sessionId of requested) {
        if (ctx.phone.follows(sessionId)) void call('refreshSessionState', [sessionId]).catch(() => undefined);
      }
      // The threads open on the core; false asks the page to name them again. Settled either way, the threads the view let go
      // of are no longer the client's (remote-session-states.ts ends their lanes).
      return ctx.phone.setVisibleSessions(requested).finally(() => {
        for (const listener of [...ctx.viewSettledListeners]) listener();
      });
    },
    searchProjectFiles: (projectIdOrWorkspaceId, query, limit, includeIgnored, includeDirectories) =>
      call('searchProjectFiles', [
        projectIdOrWorkspaceId,
        query,
        limit,
        includeIgnored === true,
        includeDirectories === true,
      ]),
    getSnapshot: () => {
      const answer = call<Awaited<ReturnType<DesktopApi['getSnapshot']>>>('getSnapshot');
      return ctx.storedView ? ctx.storedView.orStored(answer) : answer;
    },
    subscribeState: (listener) => listenOn(stateListeners, listener),
    termEnsure: (id, cwd, shell, size) =>
      call('termEnsure', size ? [id, cwd ?? null, shell ?? null, size] : [id, cwd ?? null, shell ?? null]),
    termAttach: (id) => call('termAttach', [id]),
    termDetach: (id) => detachTerminal(ctx, id),
    termProfiles: () => call('termProfiles'),
    termWrite: (id, data) => fire('termWrite', [id, data]),
    termResize: (id, cols, rows, phoneOwner) => fire('termResize', [id, cols, rows, phoneOwner === true]),
    termDispose: (id) => call('termDispose', [id]),
    subscribeTermData: (listener) => laneSubscription('terminal', termListeners, listener),
    // Rides the terminal lane the output subscription already registers.
    subscribeTermSizeOwner: (listener) => listenOn(termSizeOwnerListeners, listener),
    // A host that predates terminal activity answers "unknown method": the
    // tabs then show no dots, which is what unknown means.
    termActivity: () => call('termActivity'),
    termFocus: (id, focused) => {
      void call('termFocus', [id, focused === true]).catch(() => {});
    },
    subscribeTermActivity: (listener) => laneSubscription('terminal', ctx.termActivityListeners, listener),
    gitStatus: (cwd, options) => call('gitStatus', [cwd, options]),
    gitBranches: (cwd) => call('gitBranches', [cwd]),
    gitRenameBranch: (cwd, branch, nextBranch) => call('gitRenameBranch', [cwd, branch, nextBranch]),
    gitDeleteBranch: (cwd, branch) => call('gitDeleteBranch', [cwd, branch]),
    gitDiff: (cwd, path, staged, worktreeOnly, untracked) =>
      call('gitDiff', [cwd, path, staged === true, worktreeOnly === true, untracked === true]),
    gitApplyPatch: (cwd, path, patch, reverse) => call('gitApplyPatch', [cwd, path, patch, reverse === true]),
    gitStage: (cwd, paths) => call('gitStage', [cwd, paths]),
    gitUnstage: (cwd, paths) => call('gitUnstage', [cwd, paths]),
    gitIgnore: (cwd, path, scope) => call('gitIgnore', [cwd, path, scope]),
    gitCommit: (cwd, message) => call('gitCommit', [cwd, message]),
    gitCommitPaths: (cwd, message, paths) => call('gitCommitPaths', [cwd, message, paths]),
    gitAmend: (cwd, message, paths, expectedHead) => {
      if (expectedHead !== undefined) return call('gitAmend', [cwd, message, paths, expectedHead]);
      if (paths !== undefined) return call('gitAmend', [cwd, message, paths]);
      return call('gitAmend', [cwd, message]);
    },
    gitUndoLastCommit: (cwd, expectedHead) =>
      call('gitUndoLastCommit', expectedHead === undefined ? [cwd] : [cwd, expectedHead]),
    gitStash: (cwd, message) => call('gitStash', [cwd, message]),
    gitStashPop: (cwd) => call('gitStashPop', [cwd]),
    gitPush: (cwd) => call('gitPush', [cwd]),
    gitFetch: (cwd) => call('gitFetch', [cwd]),
    gitPull: (cwd) => call('gitPull', [cwd]),
    gitSync: (cwd) => call('gitSync', [cwd]),
    gitContinue: (cwd) => call('gitContinue', [cwd]),
    gitAbortOperation: (cwd) => call('gitAbortOperation', [cwd]),
    gitRevert: (cwd, path, untracked, mode) => call('gitRevert', [cwd, path, untracked === true, mode]),
    gitLog: (cwd, query, skip, limit) => call('gitLog', [cwd, query, skip, limit]),
    gitShow: (cwd, hash) => call('gitShow', [cwd, hash]),
    gitShowDiff: (cwd, hash, path) => call('gitShowDiff', [cwd, hash, path]),
    gitRequestContext: (cwd, input) => call('gitRequestContext', [cwd, input]),
    // The confirmation flag is part of the call: dropping it made every
    // confirmed dirty `--mixed` reset ask again on the main side.
    gitResetToCommit: (cwd, hash, mode, confirmedDirty) =>
      call('gitResetToCommit', [cwd, hash, mode, confirmedDirty === true]),
    gitRevertCommit: (cwd, hash) => call('gitRevertCommit', [cwd, hash]),
    gitCherryPickCommit: (cwd, hash) => call('gitCherryPickCommit', [cwd, hash]),
    gitCreateTag: (cwd, tag, hash) => call('gitCreateTag', [cwd, tag, hash]),
    gitDeleteTag: (cwd, tag) => call('gitDeleteTag', [cwd, tag]),
    gitReview: (cwd, source) => call('gitReview', [cwd, source]),
    gitReviewDiff: (cwd, path, untracked, source) => call('gitReviewDiff', [cwd, path, untracked === true, source]),
    gitReviewDiffs: (cwd, files, source) => call('gitReviewDiffs', [cwd, files, source]),
    gitStashList: (cwd) => call('gitStashList', [cwd]),
    gitStashApply: (cwd, ref) => call('gitStashApply', [cwd, ref]),
    gitStashDrop: (cwd, ref) => call('gitStashDrop', [cwd, ref]),
    gitShowFile: (cwd, rev, path) => call('gitShowFile', [cwd, rev, path]),
    gitGlobalConfig: () => call('gitGlobalConfig'),
    setGitGlobalConfig: (key, value) => call('setGitGlobalConfig', [key, value]),
    // gh runs on the desktop machine and its login is a DEVICE flow, so the
    // phone shows the same code and finishes it in its own browser.
    githubStarStatus: () => call('githubStarStatus'),
    starGithub: () => call('starGithub'),
    gitCliStatus: () => call('gitCliStatus'),
    installGitCli: () => call('installGitCli'),
    libreOfficeStatus: (refresh) => call('libreOfficeStatus', [refresh === true]),
    installLibreOffice: () => call('installLibreOffice'),
    githubCliStatus: () => call('githubCliStatus'),
    githubRequest: (cwd, input) => call('githubRequest', [cwd, input]),
    installGithubCli: () => call('installGithubCli'),
    githubCliLoginStart: () => call('githubCliLoginStart'),
    githubCliLoginStatus: (flowId) => call('githubCliLoginStatus', [flowId]),
    githubCliLoginCancel: (flowId) => call('githubCliLoginCancel', [flowId]),
    githubCliLogout: () => call('githubCliLogout'),
    githubCliAccount: () => call('githubCliAccount'),
    // The host machine's updater: these act on the computer running Mixdog.
    // A host without remoteParity answers none of them: keep the old inert
    // behavior for it.
    getUpdaterState: () => (parity() ? call('getUpdaterState') : LEGACY_HOST_FALLBACKS.getUpdaterState()),
    checkForDesktopUpdate: () =>
      parity() ? call('checkForDesktopUpdate') : LEGACY_HOST_FALLBACKS.checkForDesktopUpdate(),
    showDesktopUpdate: (confirmed) =>
      parity() ? call('showDesktopUpdate', [confirmed === true]) : LEGACY_HOST_FALLBACKS.showDesktopUpdate(),
    // Always registered: a page can mount before the handshake says whether the
    // host has remoteParity, and reconnects never re-subscribe. An older host
    // simply never emits the event.
    subscribeUpdaterState: (listener) => listenOn(ctx.updaterListeners, listener),
    onBrowserApproval: (listener) => {
      for (const entry of ctx.browserApprovals.values()) {
        try {
          listener(entry.prompt);
        } catch {
          /* renderer listener fault */
        }
      }
      return listenOn(ctx.browserApprovalListeners, listener);
    },
    browserApprovalDecide: async (id, decision, reason, sendText) => {
      const entry = ctx.browserApprovals.get(id);
      if (!entry) return;
      if (entry.answer(decision, reason, sendText)) {
        ctx.browserApprovals.delete(id);
      } else {
        // Sending failed before leaving the client: restore the card until the core resolves it or the link drops.
        ctx.fanOut(ctx.browserApprovalListeners, entry.prompt);
      }
    },
    // Host marks for sessions waiting on a Browser Use approval (covers unsubscribed sessions in the drawer).
    onBrowserApprovalSessions: (listener) => {
      listener(ctx.browserApprovalSessionIds);
      return listenOn(ctx.browserApprovalSessionListeners, listener);
    },
    trashProjectEntry: (projectPath, relPath) =>
      parity() ? call('trashProjectEntry', [projectPath, relPath]) : LEGACY_HOST_FALLBACKS.trashProjectEntry(),
    browserReleasePage: (pageId) =>
      parity() ? call('browserReleasePage', [pageId]) : LEGACY_HOST_FALLBACKS.browserReleasePage(),
    submitNewTask: (prompt, options, draft) => {
      const stable = { ...options, id: options?.id || newBrowserId() };
      const link = ctx.phone.sendLink?.();
      return recoverableCreation(
        (attempt) =>
          sendAttempt(
            'submitNewTask',
            [prompt, stable, draft?.route ? { ...draft, route: hostSelection(draft.route) } : (draft ?? {})],
            attempt,
            link
          ),
        async (ended) => {
          if (document.visibilityState === 'hidden' && !ended.aborted) {
            await new Promise<void>((resolve) => {
              const done = (): void => {
                document.removeEventListener('visibilitychange', visible);
                ended.removeEventListener('abort', done);
                resolve();
              };
              const visible = () => {
                if (document.visibilityState !== 'hidden') done();
              };
              document.addEventListener('visibilitychange', visible);
              ended.addEventListener('abort', done);
            });
          }
          if (!ended.aborted) await ctx.phone.synced();
        },
        { link }
      );
    },
    submitToSession: (sessionId, prompt, options) => {
      // Always with a stable id, whatever else this host serves (the flag that once gated this, `remoteParity`, waits on unrelated
      // calls): the core dedupes a start by `clientSubmissionId`, so replaying after a lost reply cannot double-submit and the
      // optimistic row keeps reconciling.
      const stable = { ...options, id: options?.id || newBrowserId() };
      const link = ctx.phone.sendLink?.();
      return recoverableCreation(
        (attempt) => sendAttempt('submitToSession', [sessionId, prompt, stable], attempt, link),
        async () => {
          await ctx.phone.synced();
        },
        // A room's message is not one the client reconciles after a lost link: it keeps the page's clock.
        { link, untimed: Boolean(roomIdOfSession(sessionId)) }
      );
    },
    abortSession: (sessionId, options = {}) => call('abortSession', [sessionId, options]),
    takeOverTurn: (sessionId, takeover) => call('takeOverTurn', [sessionId, takeover]),
    resolveToolApprovalForSession: (sessionId, id, decision) =>
      call('resolveToolApprovalForSession', [sessionId, id, decision]),
    // Settings › Notifications: the PC keeps every device's preferences; this
    // device is the connection's paired client there.
    getNotificationPreferences: () => call('getNotificationPreferences'),
    setNotificationPreferences: (deviceId, patch) => call('setNotificationPreferences', [deviceId, patch]),
    sendTestNotification: (deviceId) => call('sendTestNotification', [deviceId]),
    listConversationNotifications: () => call('listConversationNotifications'),
    setConversationNotification: (target, setting) => call('setConversationNotification', [target, setting]),
    subscribeSessionState: (listener) => sessionInbox.subscribe(listener),
    sessionStreamPosition: (sessionId) => call('sessionStreamPosition', [sessionId]),
    inheritSession: (sourceSessionId, selection, options) =>
      call('inheritSession', [sourceSessionId, hostSelection(selection ?? null), options ?? null]),
    listProviderModels: (options) => call('listProviderModels', [options]),
    setModelRoute: (selection, sessionId) => call('setModelRoute', [hostSelection(selection), sessionId]),
    setFast: (enabled, sessionId) => call('setFast', [enabled, sessionId]),
    readSettings: () => call('readSettings'),
    updateSetting: (key, enabled) => call('updateSetting', [key, enabled]),
    readActivityRailPins: () => call('readActivityRailPins'),
    updateActivityRailPins: (pins) => call('updateActivityRailPins', [pins]),
    subscribeActivityRailPins: (listener) => listenOn(ctx.activityRailPinsListeners, listener),
    updateActivityRailLayout: (layout, revision) => call('updateActivityRailLayout', [layout, revision]),
    activityRailMovesAll: () => call('activityRailMovesAll'),
    readMarkdownDefaultView: () => call('readMarkdownDefaultView'),
    writeMarkdownDefaultView: (view) => call('writeMarkdownDefaultView', [view]),
    readReplyStyle: () => call('readReplyStyle'),
    writeReplyStyle: (style) => call('writeReplyStyle', [style]),
    noteShownOnce: (what, value) => call('noteShownOnce', [what, value]),
    notifyProviderModelsChanged: (origin) => fire('notifyProviderModelsChanged', [origin]),
    subscribeProviderModelsChanged: (listener) => listenOn(ctx.providerModelsListeners, listener),
    subscribeDesktopNotices: (listener) => listenOn(ctx.desktopNoticeListeners, listener),
    dismissDiskNotice: (volume) => call('dismissDiskNotice', [volume]),
    invokeCapability: <T = unknown>(request: DesktopCapabilityRequest, options?: { signal?: AbortSignal }) => {
      if (request.capability !== 'transcribeAudio') {
        return call<DesktopCapabilityResult<T>>('invokeCapability', [hostSelection(request)]);
      }
      const signal = options?.signal;
      if (signal?.aborted) {
        return Promise.reject(new DOMException('The operation was aborted.', 'AbortError'));
      }
      const pending = new AbortController();
      const releasePending = (): void => pending.abort();
      signal?.addEventListener('abort', releasePending, { once: true });
      ctx.phone.sendLink?.()?.pending?.(pending.signal);
      return relayCall<DesktopCapabilityResult<T>>(
        'invokeCapability',
        [hostSelection(request)],
        undefined,
        signal
      ).finally(() => {
        signal?.removeEventListener('abort', releasePending);
        pending.abort();
      });
    },
    readCapabilities: (requests) => call('readCapabilities', [requests]),
    // Always present: settings pages subscribe once at mount, possibly before
    // the handshake. An older host simply never emits the event.
    subscribeSettingsChanged: (listener) => listenOn(ctx.settingsChangedListeners, listener),
    subscribeSetupOpenRequests: (listener) => listenOn(ctx.setupOpenListeners, listener),
    subscribeTurnReviewChanged: (listener) => listenOn(ctx.turnReviewChangedListeners, listener),
    subscribeOrchestrationModeChanged: (listener) => listenOn(ctx.orchestrationModeListeners, listener),
    // An older host answers `unknown method`; the caller keeps its own defaults.
    readHostDisplayPreferences: () => call('readHostDisplayPreferences'),
    // Agent visualize panel. Always present (the store connects at mount,
    // possibly before the handshake); an older host is read as having no tabs
    // and never emits the lane's event.
    onVisualizeChanged: (listener) => laneSubscription(REMOTE_VISUALIZE_LANE, ctx.visualizeListeners, listener),
    visualizeState: async () => {
      await ctx.connect();
      // Inline sources load when their pane shows (visualizePaneInline).
      return ctx.peerVisualize ? call<VisualizeSessionState[]>('visualizeState', [{ deferInline: true }]) : [];
    },
    visualizePaneInline: async (sessionId, tabId, index) => {
      await visualizeServed();
      return call('visualizePaneInline', [sessionId, tabId, index]);
    },
    // Refused like the pane reads, so an open (a chat link) can fall back to
    // the route an older host still serves instead of doing nothing.
    visualizeCommand: async (command) => {
      // Asked before the wait below, which would carry what was tapped over to the connected PC.
      refuseOverStoredView();
      await visualizeServed();
      return (await call<VisualizeCommandResult | null>('visualizeCommand', [command])) ?? undefined;
    },
    visualizePaneText: async (sessionId, tabId, index) => {
      await visualizeServed();
      return readRemoteVisualizePaneText(call, sessionId, tabId, index);
    },
    visualizePaneSource: async (sessionId, tabId, index, download) => {
      await visualizeServed();
      // Media panes stream on the encrypted media lane when it answers.
      return readRemoteVisualizePane(call, sessionId, tabId, index, laneUrl, ctx.visualizePages, download);
    },
    visualizePanePages: async (sessionId, tabId, index, options) => {
      await visualizeServed();
      return call('visualizePanePages', [sessionId, tabId, index, options]);
    },
    visualizeExport: async (sessionId, tabId, format, pane) => {
      refuseOverStoredView();
      await ctx.connect();
      // The export arrives as a download: a host without the lane cannot hand it over.
      if (!ctx.peerVisualize || !ctx.peerFileDownloads)
        throw new FileDownloadError('host-too-old', 'Update Mixdog on the PC to download its files.');
      return call('visualizeExport', [sessionId, tabId, format, pane]);
    },
    // '' unless the host serves the encrypted HTTP lane and the service worker that decrypts it controls this page.
    mediaUrl: (assetId, variant) => laneUrl(assetId, variant),
  };
  // Presence-checked members: read as absent unless the CURRENT host
  // advertised remoteParity. Evaluated per read, because this object exists
  // before any handshake and a reconnect may land on a different host.
  const gated: Pick<DesktopApi, GatedKey> = {
    // Image/audio/video previews stream over the encrypted media lane when
    // the host offers it; otherwise they ride the RPC lane as ranged reads
    // into blob: URLs. Local pages become a srcdoc document.
    ...createRemotePreviewApi(call, laneUrl, ctx.visualizePages),
    // The PC's loopback address of a local page, for the PC's own browser pane
    // (a host that predates the method answers `unknown method`).
    localPageUrl: (projectPath, relPath, accessToken) =>
      call<string>('localPageUrl', [projectPath, relPath, accessToken ?? null]),
    githubCliLoginOpenBrowser: (flowId, options) => call('githubCliLoginOpenBrowser', [flowId, options]),
    ghPrList: (cwd) => call('ghPrList', [cwd]),
    ghPrDefaultBranch: (cwd) => call('ghPrDefaultBranch', [cwd]),
    ghPrCreate: (cwd, input) => call('ghPrCreate', [cwd, input]),
    ghPrView: (cwd, number) => call('ghPrView', [cwd, number]),
    ghPrCheckout: (cwd, number) => call('ghPrCheckout', [cwd, number]),
    ghPrMerge: (cwd, number, method, expectedHead) =>
      call('ghPrMerge', expectedHead === undefined ? [cwd, number, method] : [cwd, number, method, expectedHead]),
    ghPrDiff: (cwd, number) => call('ghPrDiff', [cwd, number]),
  };
  for (const key of Object.keys(gated) as GatedKey[]) {
    Object.defineProperty(api, key, {
      enumerable: true,
      get: () => (parity() ? gated[key] : undefined),
    });
  }
  Object.defineProperty(api, 'routeAutoEffort', { enumerable: true, get: routeAutoEffort });
  Object.defineProperty(api, 'projectRecovery', {
    enumerable: true,
    get: () =>
      ctx.peerProjectRecovery === true
        ? (project: string, request: ProjectRecoveryRequest) => call('projectRecovery', [project, request])
        : undefined,
  });
  // Read per access like the members below: a reconnect may reach a host that
  // predates `browserDrive`, and the pane must then never send `viewport`.
  Object.defineProperty(api, 'remoteBrowserDrive', { enumerable: true, get: () => ctx.peerBrowserDrive === true });
  // Read per access: only a host advertising `browserFit` honours a
  // take-over's fit and marks its frames, so only there may the pane wait.
  // null: no host authenticated yet (disconnected): not known either way.
  Object.defineProperty(api, 'remoteBrowserFit', { enumerable: true, get: () => ctx.peerBrowserFit });
  // Read per access: a reconnect may reach a host that predates `browserInputOrder`.
  Object.defineProperty(api, 'remoteBrowserInputOrder', {
    enumerable: true,
    get: () => ctx.peerBrowserInputOrder === true,
  });
  // The WebRTC live view and ordered relay input (shared/remote-webrtc.ts):
  // read per access, a reconnect may reach a host that predates `browserWebrtc`.
  const webrtc: Required<RemoteWebrtcBridge> = {
    remoteBrowserWebrtc: REMOTE_WEBRTC_VERSION,
    remoteBrowserWebrtcSignal: (signal) => call<void>(REMOTE_WEBRTC_SIGNAL_METHOD, [signal]),
    onRemoteBrowserWebrtc: (listener) => listenOn(ctx.remoteBrowserWebrtcListeners, listener),
    remoteScreenDisplays: () => call<unknown>(REMOTE_WEBRTC_SCREEN_DISPLAYS_METHOD, []),
    remoteBrowserControlOrdered: (sessionId, input, order) => call('browserRemoteControl', [sessionId, input, order]),
  };
  for (const key of Object.keys(webrtc) as Array<keyof RemoteWebrtcBridge>) {
    Object.defineProperty(api, key, {
      enumerable: true,
      get: () => {
        if (ctx.peerBrowserWebrtc === REMOTE_WEBRTC_VERSION) return webrtc[key];
        return key === 'remoteBrowserWebrtc' ? 0 : undefined;
      },
    });
  }
  // Read per access: a reconnect may reach a host without conversation tab controls.
  Object.defineProperty(api, 'remoteBrowserSessionTabs', {
    enumerable: true,
    get: () => ctx.peerBrowserSessionTabs === true,
  });
  // Read per access: a reconnect may reach a host that predates `termSizeOwner`.
  Object.defineProperty(api, 'remoteTermSizeOwner', { enumerable: true, get: () => ctx.peerTermSizeOwner === true });
  // Read per access: a reconnect may reach a host that predates `approvalInstead`.
  Object.defineProperty(api, 'remoteInsteadRefused', {
    enumerable: true,
    get: () => ctx.peerApprovalInstead !== true,
  });
  // Read per access: a reconnect may reach a host that predates `usageRequests`.
  Object.defineProperty(api, 'remoteUsageRequests', { enumerable: true, get: () => ctx.peerUsageRequests === true });
  // Read per access: only a host advertising `secretInput` takes the value a takeover ends in from this device. A secret card
  // (`provideSecretInput`) is never answered from here.
  Object.defineProperty(api, 'provideHandoffValue', {
    enumerable: true,
    get: () =>
      ctx.peerSecretInput === true
        ? (requestId: string, value: string) => call<boolean>('provideHandoffValue', [requestId, value])
        : undefined,
  });
  Object.defineProperty(api, 'listHostDirectories', {
    enumerable: true,
    get: () => (ctx.peerHostDirectories === true ? (path: string) => call('listHostDirectories', [path]) : undefined),
  });
  // The remote browser pane's extras follow their own flag: a host that
  // predates `browserParity` leaves them absent and the pane keeps one stream.
  const browserGated: Pick<DesktopApi, BrowserGatedKey> = {
    remoteBrowserTabs: (watch) => call('browserRemoteTabs', [watch]),
    remoteBrowserOpenTab: (url) => call('browserRemoteTabOpen', [url]),
    remoteBrowserCloseTab: (id) => call('browserRemoteTabClose', [id]),
    onRemoteBrowserTabs: (listener) => listenOn(ctx.remoteBrowserTabListeners, listener),
    // What the PC recorded, never `preview`: a remote read makes the PC request nothing.
    browserPageIdentity: (url) => call('browserPageIdentity', [url]),
    onBrowserPageIdentityChanged: (listener) => listenOn(ctx.browserPageIdentityListeners, listener),
    browserHistorySearch: (query) => call('browserHistorySearch', [query]),
    browserCredentialSuggestions: (sessionId) => call('browserCredentialSuggestions', [sessionId]),
    browserCredentialFill: (sessionId, credentialId) => call('browserCredentialFill', [sessionId, credentialId]),
    browserProfileImportSources: () => call('browserProfileImportSources'),
    browserProfileImportStart: (request) => call('browserProfileImportStart', [request]),
    onBrowserProfileImportProgress: (listener) => listenOn(ctx.browserImportProgressListeners, listener),
  };
  for (const key of Object.keys(browserGated) as BrowserGatedKey[]) {
    Object.defineProperty(api, key, {
      enumerable: true,
      get: () => (ctx.peerBrowserParity === true ? browserGated[key] : undefined),
    });
  }
  return api as DesktopApi;
};

// The phone's last view, kept on the phone: a cold start shows the conversation that was open last and the session list from
// it at once, while the connection to the PC is made, and the PC's own state takes its place when it arrives. Shown and stored
// only in the phone app, whose system key store holds the key (remote-stored-view-vault.ts).
import type { DesktopSessionStateUpdate, DesktopSessionSummary } from '../shared/contract';
import { DESKTOP_READ_CAPABILITIES } from '../shared/contract-capabilities';
import { NATIVE_BACKGROUND_EVENT, nativeAppInfo } from '../shared/native-app';
import { markPartialCatalog } from '../shared/session-catalog';
import type { Snapshot } from './desktop-types';
import { REMOTE_CONNECTION_READY_EVENT, isStoredViewShown, markStoredViewShown } from './remote-connection-state';
import { holdsOpen, readStoredView, storedRows, storedSnapshot, type StoredView } from './remote-stored-view-content';
import { clearStoredView, createStoredViewVault, type StoredViewVault } from './remote-stored-view-vault';
import { LAST_SESSION_STORAGE_KEY, type RemoteShimContext } from './remote-shim-state';
import { clearSidebarParts, readSidebarParts, showStoredSidebar, type StoredSidebar } from './stored-sidebar';

/** After the connection synced or another conversation was opened: its first reads and paints are done by then. */
const SAVE_AFTER_MS = 4_000;

/** All that waits for the PC over a stored view: reads, the output of a running terminal and the changes of an open folder, none
 *  of which has an effect on the PC. Every other call is refused (stored-view-refusal.ts), what the app reports by itself too: it
 *  does so again once the PC is there. The one exception is an answer given on an approval's own notification: it is the user's
 *  decision of now, and names what it answers. */
const WAITS_FOR_PC = new Set([
  'activityRailMovesAll',
  'answerApprovalNotification',
  'browserCredentialSuggestions',
  'browserHistorySearch',
  'browserPageIdentity',
  'browserProfileImportSources',
  'browserRemoteTabs',
  'codeGraphQuery',
  'folderUnwatch',
  'folderWatch',
  'getNotificationPreferences',
  'getQuotaAutoResume',
  'getSnapshot',
  'getUpdaterState',
  'ghPrDefaultBranch',
  'ghPrDiff',
  'ghPrList',
  'ghPrView',
  'gitBranches',
  'gitCliStatus',
  'gitDiff',
  'gitGlobalConfig',
  'gitLog',
  'gitRequestContext',
  'gitReview',
  'gitReviewDiff',
  'gitReviewDiffs',
  'gitShow',
  'gitShowDiff',
  'gitShowFile',
  'gitStashList',
  'gitStatus',
  'githubCliAccount',
  'githubCliLoginStatus',
  'githubCliStatus',
  'githubStarStatus',
  'libreOfficeStatus',
  'listAgentPool',
  'listConversationNotifications',
  'listHostDirectories',
  'listProjectDir',
  'listProjects',
  'listProviderModels',
  'listRewindTargets',
  'listSessions',
  'moveTranscriptWindow',
  'prefetchSession',
  'previewDocumentPages',
  'previewProjectFile',
  'previewProjectFileRange',
  'previewProjectPage',
  'previewProjectPageFiles',
  'previewUndo',
  'readActivityRailPins',
  'readAttachmentThumbnail',
  'readCapabilities',
  'readClaudeThinking',
  'readEditorBackup',
  'readEditorSettings',
  'readHostDisplayPreferences',
  'readLocalFile',
  'readMarkdownDefaultView',
  'readProjectFile',
  'readReplyStyle',
  'readSettings',
  'readShellJobOutput',
  'readStoredFile',
  'readTranscriptHistory',
  'readTranscriptItem',
  'refreshSessionState',
  'resolveLocalPaths',
  'searchProjectFiles',
  'searchSessionContent',
  'searchWorkspaceText',
  'sessionStreamPosition',
  'statProjectFile',
  'storage/getStorageSummary',
  'storage/listStorageItems',
  'storage/previewStorageClean',
  'termActivity',
  'termAttach',
  'termProfiles',
  'viewerDevice',
  'visualizePaneAssets',
  'visualizePaneFile',
  'visualizePaneInline',
  'visualizePanePages',
  'visualizePaneRange',
  'visualizeState',
]);
/** A proxy's test connects from the PC. */
const READ_CAPABILITIES: ReadonlySet<unknown> = new Set(
  DESKTOP_READ_CAPABILITIES.filter((capability) => capability !== 'testNetworkProxy')
);

export function refusedOverStoredView(method: string, params: readonly unknown[]): boolean {
  if (!isStoredViewShown()) return false;
  const named = params[0] as { capability?: unknown } | null | undefined;
  if (method === 'invokeCapability') return !READ_CAPABILITIES.has(named?.capability);
  // An open GitHub panel loads its list by itself.
  if (method === 'githubRequest') return !(params[1] as { action: string }).action.endsWith('.list');
  return !WAITS_FOR_PC.has(method);
}

export interface RemoteStoredView {
  /** Shows what is stored of this pairing, if the PC's state has not come first. */
  restore(): Promise<void>;
  /** The page's first read of the PC's own snapshot: none over a stored view, which waits for nothing. */
  orStored<T>(answer: Promise<T>): Promise<T | null>;
  /** A session's state, as it is published to the page. */
  heard(update: DesktopSessionStateUpdate): void;
  /** The PC does not have this session any more: nothing of it stays, on the phone or on the screen. */
  deleted(sessionId: string): void;
  /** The pairing ended: nothing of it stays, on the phone or on the screen. */
  forget(): void;
}

const lastSessionId = (): string => {
  try {
    return localStorage.getItem(LAST_SESSION_STORAGE_KEY) || '';
  } catch {
    return '';
  }
};

const gone = (sessionId: string): DesktopSessionStateUpdate => ({
  sessionId,
  snapshot: null as unknown as DesktopSessionStateUpdate['snapshot'],
  frameSource: 'live',
  laneEnd: 'gone',
});

const sameSidebar = (left: StoredSidebar, right: StoredSidebar): boolean =>
  Object.keys(left).length === Object.keys(right).length &&
  Object.entries(left).every(([name, value]) => right[name] === value);

export function installStoredView(ctx: RemoteShimContext): RemoteStoredView {
  let generation = 0;
  let vault: { scope: string; store: StoredViewVault } | null = null;
  /** What the phone's record holds, as last read or written. */
  let held: StoredView | null = null;
  let saved: { rows: unknown; snapshot: unknown; sessionId: string; sidebar: StoredSidebar } | null = null;
  /** The stored list the page shows, until the PC's own. */
  let restoredRows: DesktopSessionSummary[] | null = null;
  /** The stored conversation the page shows, until its live state. */
  let shownStored = '';
  /** The live state of each session the PC sent and has not ended. */
  const lanes = new Map<string, Snapshot>();
  let timer: number | null = null;
  let tellShown = (): void => undefined;
  const shown = new Promise<void>((resolve) => {
    tellShown = resolve;
  });

  const vaultOf = (): StoredViewVault | null => {
    const pairing = ctx.e2eePairing;
    // No native bridge, no key: a browser page stores nothing.
    if (!pairing || !ctx.deviceId || !nativeAppInfo()?.call) return null;
    const scope = [ctx.serverBase, ctx.deviceId, pairing.serverPublicKey, pairing.pairingSecret].join('\n');
    if (vault?.scope === scope) return vault.store;
    const made = generation;
    const store = createStoredViewVault({
      recordKey: ctx.pairingKeys.token,
      hostId: ctx.deviceId.toLowerCase(),
      scope,
      current: () => generation === made,
    });
    vault = { scope, store };
    return store;
  };

  const save = (): void => {
    if (timer !== null) window.clearTimeout(timer);
    timer = null;
    const listed = ctx.sessionsCatalog.get();
    const store = ctx.everConnected && listed && listed !== restoredRows ? vaultOf() : null;
    if (!store || !listed) return;
    const sessionId = lastSessionId();
    const lane = lanes.get(sessionId);
    const sidebar = readSidebarParts();
    if (
      saved &&
      saved.rows === listed &&
      saved.snapshot === lane &&
      saved.sessionId === sessionId &&
      sameSidebar(saved.sidebar, sidebar)
    )
      return;
    saved = { rows: listed, snapshot: lane, sessionId, sidebar };
    const rows = storedRows(listed);
    const known = holdsOpen(rows, sessionId);
    const fresh = known && lane ? storedSnapshot({ ...lane, sessionId }) : null;
    // A session not read yet on this connection keeps what is stored of it.
    const snapshot = fresh ?? (known && !lane && held?.sessionId === sessionId ? held.snapshot : null);
    const view: StoredView = {
      rows,
      sidebar: { ...held?.sidebar, ...sidebar },
      sessionId: snapshot ? sessionId : '',
      snapshot,
    };
    held = view;
    void store.write(view);
  };
  const saveSoon = (): void => {
    if (timer !== null) return;
    timer = window.setTimeout(() => {
      timer = null;
      if (typeof window.requestIdleCallback === 'function')
        window.requestIdleCallback(save, { timeout: SAVE_AFTER_MS });
      else save();
    }, SAVE_AFTER_MS);
  };

  /** What the PC no longer lists leaves the phone's record. It is not told deleted (`subscribeSessionDeleted` alone tells that):
   *  the conversation on the screen, and its draft, wait for its state. */
  const listChanged = (rows: DesktopSessionSummary[]): void => {
    if (rows === restoredRows) return;
    restoredRows = null;
    if (!held) return;
    const listed = new Map(rows.map((row) => [row.id, Boolean(row.archived)]));
    if (held.rows.some((row) => listed.get(row.id) !== Boolean(row.archived))) save();
  };
  ctx.sessionsCatalog.subscribe(listChanged);

  if (nativeAppInfo()?.call) {
    const leaving = (): void => {
      if (document.visibilityState === 'hidden') save();
    };
    document.addEventListener('visibilitychange', leaving);
    window.addEventListener('pagehide', save);
    window.addEventListener(NATIVE_BACKGROUND_EVENT, save);
    window.addEventListener(REMOTE_CONNECTION_READY_EVENT, saveSoon);
  }

  return {
    async restore() {
      const asked = generation;
      const view = readStoredView(await vaultOf()?.read());
      if (!view || asked !== generation || ctx.everConnected) return;
      held = view;
      restoredRows = markPartialCatalog(view.rows);
      markStoredViewShown();
      showStoredSidebar(view.sidebar);
      ctx.sessionsCatalog.publish(view.rows);
      if (view.snapshot) {
        shownStored = view.sessionId;
        ctx.sessionInbox.publish({
          sessionId: view.sessionId,
          snapshot: { ...view.snapshot, transcriptPreview: true, transcriptStored: true } as never,
          frameSource: 'replay',
        });
      }
      tellShown();
    },
    orStored: (answer) =>
      ctx.everConnected ? answer : Promise.race([answer, shown.then(() => (isStoredViewShown() ? null : answer))]),
    heard(update) {
      if (update.frameSource !== 'live') return;
      const { sessionId } = update;
      if (!update.snapshot) {
        // Let go of by the page, the conversation open last is still what the next start shows.
        if (update.laneEnd === 'gone' || sessionId !== lastSessionId()) lanes.delete(sessionId);
        return;
      }
      if (sessionId === shownStored) shownStored = '';
      const opened = !lanes.has(sessionId);
      lanes.set(sessionId, update.snapshot as Snapshot);
      if (opened) saveSoon();
    },
    deleted(sessionId) {
      lanes.delete(sessionId);
      if (sessionId === shownStored) ctx.sessionInbox.publish(gone(sessionId));
      if (!held?.rows.some(({ id }) => id === sessionId)) return;
      const kept = held.sessionId === sessionId ? { ...held, sessionId: '', snapshot: null } : held;
      held = { ...kept, rows: held.rows.filter(({ id }) => id !== sessionId) };
      void vaultOf()?.write(held);
    },
    forget() {
      generation += 1;
      vault = null;
      if (timer !== null) window.clearTimeout(timer);
      timer = null;
      const shownSession = isStoredViewShown() ? held?.sessionId : undefined;
      held = null;
      saved = null;
      restoredRows = null;
      lanes.clear();
      clearSidebarParts();
      void clearStoredView(ctx.pairingKeys.token, ctx.deviceId.toLowerCase());
      if (shownSession === undefined) return;
      ctx.sessionsCatalog.publish([]);
      if (shownSession) ctx.sessionInbox.publish(gone(shownSession));
    },
  };
}

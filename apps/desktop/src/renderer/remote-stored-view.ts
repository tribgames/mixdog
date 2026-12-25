// The phone's last view, kept on the phone: a cold start shows the conversation that was open last and the session list from
// it at once, while the connection to the PC is made, and the PC's own state takes its place when it arrives. Shown and stored
// only in the phone app, whose system key store holds the key (remote-stored-view-vault.ts).
import type { DesktopSessionStateUpdate, DesktopSessionSummary } from '../shared/contract';
import { DESKTOP_READ_CAPABILITIES } from '../shared/contract-capabilities';
import { NATIVE_BACKGROUND_EVENT, nativeAppInfo } from '../shared/native-app';
import { markPartialCatalog } from '../shared/session-catalog';
import type { Snapshot } from './desktop-types';
import { REMOTE_CONNECTION_READY_EVENT, isStoredViewShown, markStoredViewShown } from './remote-connection-state';
import { readStoredView, storedRows, storedSnapshot, type StoredView } from './remote-stored-view-content';
import { clearStoredView, createStoredViewVault, type StoredViewVault } from './remote-stored-view-vault';
import { LAST_SESSION_STORAGE_KEY, type RemoteShimContext } from './remote-shim-state';

/** After the connection synced or another conversation was opened: its first reads and paints are done by then. */
const SAVE_AFTER_MS = 4_000;

/** Calls that act on a conversation, or start one: over a stored view they are refused at once, as with the link down, never
 *  kept to be made once the PC answers. An answer given on an approval's own notification is not among them: it names what it
 *  answers. */
const ACTIONS = new Set([
  'abandonUndo',
  'abortSession',
  'agentRoomAction',
  'cancelQuotaResume',
  'continueSessionInModel',
  'deleteSession',
  'inheritSession',
  'provideSecretInput',
  'releaseShellJob',
  'renameSession',
  'resetAgentHome',
  'scheduleQuotaResume',
  'setFast',
  'setModelRoute',
  'setSessionArchived',
  'setSessionFavorite',
  'setSessionProject',
  'stopShellJob',
  'submitNewTask',
  'submitToSession',
  'takeOverTurn',
  'undoToPoint',
]);
const READ_CAPABILITIES: ReadonlySet<string> = new Set(DESKTOP_READ_CAPABILITIES);

export function refusedOverStoredView(method: string, params: readonly unknown[]): boolean {
  if (!isStoredViewShown()) return false;
  if (method !== 'invokeCapability') return ACTIONS.has(method);
  return !READ_CAPABILITIES.has(String((params[0] as { capability?: unknown } | undefined)?.capability));
}

export interface RemoteStoredView {
  /** Shows what is stored of this pairing, if the PC's state has not come first. */
  restore(): Promise<void>;
  /** The page's first read of the PC's own snapshot: none over a stored view, which waits for nothing. */
  orStored<T>(answer: Promise<T>): Promise<T | null>;
  /** A session's state, as it is published to the page. */
  heard(update: DesktopSessionStateUpdate): void;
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

export function installStoredView(ctx: RemoteShimContext): RemoteStoredView {
  let generation = 0;
  let vault: { generation: number; scope: string; store: StoredViewVault } | null = null;
  /** What the phone's record holds, as last read or written. */
  let held: StoredView | null = null;
  let saved: { rows: unknown; snapshot: unknown; sessionId: string } | null = null;
  /** The stored list the page shows, until the PC's own. */
  let restoredRows: DesktopSessionSummary[] | null = null;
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
    if (vault?.generation === generation && vault.scope === scope) return vault.store;
    const made = generation;
    const store = createStoredViewVault({
      recordKey: ctx.pairingKeys.token,
      hostId: ctx.deviceId.toLowerCase(),
      scope,
      current: () => generation === made,
    });
    vault = { generation: made, scope, store };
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
    if (saved && saved.rows === listed && saved.snapshot === lane && saved.sessionId === sessionId) return;
    saved = { rows: listed, snapshot: lane, sessionId };
    const rows = storedRows(listed);
    const known = rows.some((row) => row.id === sessionId);
    const fresh = known && lane ? storedSnapshot({ ...lane, sessionId }) : null;
    // A session not read yet on this connection keeps what is stored of it.
    const snapshot = fresh ?? (known && !lane && held?.sessionId === sessionId ? held.snapshot : null);
    const view: StoredView = { rows, sessionId: snapshot ? sessionId : '', snapshot };
    held = view;
    void store.write(view);
  };
  const saveSoon = (): void => {
    if (timer !== null) return;
    timer = window.setTimeout(() => {
      timer = null;
      if (typeof window.requestIdleCallback === 'function') window.requestIdleCallback(save, { timeout: SAVE_AFTER_MS });
      else save();
    }, SAVE_AFTER_MS);
  };

  /** The PC's whole list, the first after a stored view: a conversation it lacks was deleted while the phone was away. */
  const leaveDeleted = (rows: readonly DesktopSessionSummary[]): void => {
    if (!restoredRows) return;
    const sessionId = held?.sessionId;
    restoredRows = null;
    if (!sessionId || lanes.has(sessionId) || rows.some((row) => row.id === sessionId)) return;
    for (const listener of [...ctx.sessionDeletedListeners]) listener(sessionId);
    ctx.sessionInbox.publish(gone(sessionId));
  };
  const listChanged = (rows: DesktopSessionSummary[]): void => {
    if (rows === restoredRows) return;
    leaveDeleted(rows);
    if (!held) return;
    const open = new Set(rows.filter((row) => !row.archived).map((row) => row.id));
    if (held.rows.some((row) => !open.has(row.id))) save();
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
      ctx.sessionsCatalog.publish(view.rows);
      if (view.snapshot) {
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
      const opened = !lanes.has(sessionId);
      lanes.set(sessionId, update.snapshot as Snapshot);
      if (opened) saveSoon();
    },
    forget() {
      generation += 1;
      if (timer !== null) window.clearTimeout(timer);
      timer = null;
      const shownSession = isStoredViewShown() ? held?.sessionId : undefined;
      held = null;
      saved = null;
      restoredRows = null;
      lanes.clear();
      void clearStoredView(ctx.pairingKeys.token, ctx.deviceId.toLowerCase());
      if (shownSession === undefined) return;
      ctx.sessionsCatalog.publish([]);
      if (shownSession) ctx.sessionInbox.publish(gone(shownSession));
    },
  };
}

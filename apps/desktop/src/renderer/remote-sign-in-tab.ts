import type { ProtocolClient, SessionFold } from '../../../../packages/protocol-client/src/index.ts';
import { BROWSER_TAB_GONE_MESSAGE } from '../shared/browser-page-control';
import { asRecord } from './text-format';

/** The tab this app opened for a pending sign-in whose own was closed. */
interface ReopenedTab {
  request: string;
  session: string;
  /** The sign-in's address was sent to it. */
  sent: boolean;
  /** The session's tabs before it. */
  before: string[];
  /** Its id, once a frame of the page told it (the PC answers a new tab with none). */
  tab?: string;
}

interface SignInTabs {
  /** The one changed last comes last. */
  reopened: ReopenedTab[];
  /** The tabs of the session streamed last. */
  strip: { session: string; ids: string[] } | null;
}

/** Kept over a reload of this app, or a sign-in asked for again would get one more tab. Ids only. */
const STORAGE_KEY = 'mixdog.remote-reopened-sign-in';
/** Sign-ins kept, over all sessions: how one ended is not told here. */
const KEPT_SIGN_INS = 20;

function stored(): ReopenedTab[] {
  try {
    const value: unknown = JSON.parse(window.localStorage.getItem(STORAGE_KEY) ?? 'null');
    if (!Array.isArray(value)) return [];
    return value.filter((tab) => typeof asRecord(tab)?.request === 'string' && Array.isArray(asRecord(tab)?.before));
  } catch {
    return [];
  }
}

function store(tabs: ReopenedTab[]): void {
  try {
    if (tabs.length) window.localStorage.setItem(STORAGE_KEY, JSON.stringify(tabs));
    else window.localStorage.removeItem(STORAGE_KEY);
  } catch {
    // Without storage they are known until the next reload.
  }
}

const connections = new WeakMap<object, SignInTabs>();
function tabsOf(connection: object): SignInTabs {
  let tabs = connections.get(connection);
  if (!tabs) {
    tabs = { reopened: stored(), strip: null };
    connections.set(connection, tabs);
  }
  return tabs;
}

function keep(connection: object, tab: ReopenedTab): ReopenedTab {
  const tabs = tabsOf(connection);
  tabs.reopened = [...tabs.reopened.filter((held) => held.request !== tab.request), tab].slice(-KEPT_SIGN_INS);
  store(tabs.reopened);
  return tab;
}

/** The pending sign-in handed over on page `tab`, and its address. */
function signInOnTab(client: ProtocolClient<SessionFold>, tab: string): { request: string; url: string } | null {
  for (const request of client.pendingServerRequests()) {
    const params = asRecord(request.params);
    const page = asRecord(asRecord(params?.card)?.takeover);
    if (page?.purpose !== 'login' || String(page.tab || '').toLowerCase() !== tab) continue;
    const url = String(page.url || '');
    return url ? { request: `${request.id}@${params?.requestedAt ?? ''}`, url } : null;
  }
  return null;
}

const isGone = (error: unknown): boolean => error instanceof Error && error.message.includes(BROWSER_TAB_GONE_MESSAGE);

/** Selects a tab of the session (`send`: a page control of that session). A
 *  pending sign-in's tab that was closed is opened again at the sign-in's
 *  address, once: asked for again, the page the user may have begun to fill in is shown. */
export async function selectSessionTab(
  connection: object,
  client: () => ProtocolClient<SessionFold>,
  session: string,
  control: { tabId: string },
  send: (control: Record<string, unknown>) => Promise<unknown>
): Promise<unknown> {
  try {
    return await send(control);
  } catch (error) {
    const signIn = isGone(error) ? signInOnTab(client(), control.tabId) : null;
    if (!signIn) throw error;
    const { reopened, strip } = tabsOf(connection);
    let tab = reopened.find((held) => held.request === signIn.request) ?? null;
    if (tab?.tab) {
      try {
        return await send({ type: 'select-tab', tabId: tab.tab });
      } catch (again) {
        if (!isGone(again)) throw again;
        tab = null;
      }
    }
    if (!tab) {
      const before = [control.tabId, ...(strip?.session === session ? strip.ids : [])];
      await send({ type: 'new-tab' });
      tab = keep(connection, { request: signIn.request, session, sent: false, before });
    }
    if (!tab.sent) {
      await send({ type: 'navigate', url: signIn.url });
      keep(connection, { ...tab, sent: true });
    }
    return null;
  }
}

/** A frame of a streamed page arrived: it names the session's tabs and, by its document, the one shown. */
export function noteStreamedTabs(connection: object, value: unknown): void {
  const frame = asRecord(value);
  const session = String(frame?.sessionId || '');
  if (!session) return;
  const tabs = tabsOf(connection);
  const listed = Array.isArray(frame?.tabs) ? frame.tabs : [];
  tabs.strip = { session, ids: listed.map((tab) => String(asRecord(tab)?.id ?? '')) };
  const shown = String(frame?.documentId || '').split(':')[0];
  const ofSession = tabs.reopened.filter((held) => held.session === session);
  if (!shown || ofSession.some((held) => held.tab === shown)) return;
  const opened = ofSession.filter((held) => !held.tab && !held.before.includes(shown)).at(-1);
  if (opened) keep(connection, { ...opened, tab: shown });
}

/** This device was unpaired. */
export function forgetReopenedTabs(connection: object): void {
  connections.delete(connection);
  store([]);
}

import type {
  DesktopBrowserTakeoverOpenResult,
  DesktopBrowserTakeoverState,
  DesktopLoginTakeover,
  DesktopLoginTakeoverState,
} from '../shared/contract-browser';
import type { TakeoverPage } from './browser/user-takes-page';

export interface TakeoverStateUpdate {
  sessionId?: unknown;
  snapshot?: unknown;
  /** The core's id of the takeover `snapshot` shows, where its card has another one. */
  requestId?: string;
  /** The session's takeover that ended with this update; `done`: the user finished it. */
  ended?: { id: string; done: boolean };
}

/** The in-app browser's part in a takeover (browser/user-takes-page.ts). */
export interface TakeoverBrowser {
  openTakeoverPage(sessionId: string, takeover: TakeoverPage): Promise<DesktopBrowserTakeoverOpenResult>;
  endTakeoverPage(sessionId: string, id: string, done: boolean): void;
}

export interface TakeoverStateDeps {
  gate: { onSessionState(update: { sessionId: string; snapshot: unknown }): string };
  /** The sign-in a snapshot's takeover asks for, else null. */
  loginOf(snapshot: unknown): { url: string } | null;
  /** Settles true once the agent has stopped and the user may act, false when the takeover ends first. */
  ready(sessionId: string, id: string): Promise<boolean>;
  /** The in-app browser host, once it exists. */
  browser(): TakeoverBrowser | null | undefined;
  /** The same, started when it is not up. */
  ensureBrowser(): Promise<TakeoverBrowser>;
  /** Fixes the handed-over page as the takeover starts; false when the tab cannot be handed over (the takeover is declined). */
  capture(sessionId: string, takeover: TakeoverPage): boolean;
  /** Every open sign-in as the browser sees it, for every client (`hostState.loginTakeover`). */
  publish(state: DesktopLoginTakeoverState): void;
  /** One of them changed, for this PC's own window. */
  tell(state: DesktopBrowserTakeoverState): void;
  /** A page that should have opened by itself did not. */
  onOpenFailed(sessionId: string, id: string, message: string): void;
}

interface Offer {
  page: TakeoverPage;
  requestId: string;
}

const failed = (message: string): DesktopBrowserTakeoverOpenResult => ({ status: 'failed', message });
const ENDED = 'The request for this page has ended.';

/** The open browser takeovers of this PC: which page each hands over, and what its sign-in card shows. */
export function createTakeoverState(deps: TakeoverStateDeps) {
  const offers = new Map<string, Offer>();
  const logins = new Map<string, DesktopLoginTakeover>();

  function set(sessionId: string, state: DesktopLoginTakeover): void {
    logins.set(sessionId, state);
    deps.publish(Object.fromEntries(logins));
    deps.tell({ sessionId, ...state });
  }

  function clear(sessionId: string, id: string): void {
    if (logins.get(sessionId)?.id !== id) return;
    logins.delete(sessionId);
    deps.publish(Object.fromEntries(logins));
    deps.tell({ sessionId, id, opened: false });
  }

  /** Shows the page of takeover `id`, however its card names it (the card's id or the request's). */
  async function open(sessionId: string, id: string): Promise<DesktopBrowserTakeoverOpenResult> {
    const offer = offers.get(sessionId);
    if (!offer || (offer.page.id !== id && offer.requestId !== id)) return failed(ENDED);
    try {
      const ready = await deps.ready(sessionId, offer.page.id);
      if (!ready || offers.get(sessionId) !== offer) return failed(ENDED);
      const browser = await deps.ensureBrowser();
      if (offers.get(sessionId) !== offer) return failed(ENDED);
      return await browser.openTakeoverPage(sessionId, offer.page);
    } catch (error) {
      return failed(error instanceof Error ? error.message : String(error));
    }
  }

  function start(sessionId: string, update: TakeoverStateUpdate): void {
    const approval = (update.snapshot as { toolApproval?: { id?: unknown; takeover?: Record<string, unknown> | null } })
      .toolApproval;
    const text = (value: unknown): string => (typeof value === 'string' ? value : '');
    const login = deps.loginOf(update.snapshot);
    const page: TakeoverPage = {
      id: String(approval?.id ?? 'takeover'),
      tab: text(approval?.takeover?.tab),
      url: login?.url ?? text(approval?.takeover?.url),
      login: login !== null,
    };
    offers.set(sessionId, { page, requestId: update.requestId ?? page.id });
    if (page.login) set(sessionId, { id: page.id, opened: false });
    // The page is fixed as the takeover starts (sign-in or not), so later tab moves never retarget it. A tab that
    // cannot be handed over declines the takeover with the reason.
    if (!deps.capture(sessionId, page)) {
      offers.delete(sessionId);
      clear(sessionId, page.id);
      return;
    }
    // A sign-in waits for its card; any other step's page opens by itself.
    if (page.login) return;
    void open(sessionId, page.id).then((result) => {
      if (result.status === 'failed' && offers.get(sessionId)?.page === page) {
        deps.onOpenFailed(sessionId, page.id, result.message ?? '');
      }
    });
  }

  return {
    onState(update: TakeoverStateUpdate): void {
      const sessionId = String(update?.sessionId || '');
      if (!sessionId || !update.snapshot) return;
      const surface = deps.gate.onSessionState({ sessionId, snapshot: update.snapshot });
      if (update.ended) {
        const { id, done } = update.ended;
        if (offers.get(sessionId)?.page.id === id) offers.delete(sessionId);
        clear(sessionId, id);
        deps.browser()?.endTakeoverPage(sessionId, id, done);
      }
      if (surface === 'browser') start(sessionId, update);
    },
    /** The browser reports a sign-in's page: opened, refused by the provider, gone. */
    pageChanged(sessionId: string, state: DesktopLoginTakeover): void {
      if (logins.get(sessionId)?.id === state.id) set(sessionId, state);
    },
    open,
    /** Every open sign-in again, for a window whose document just loaded. */
    retell(): void {
      for (const [sessionId, state] of logins) deps.tell({ sessionId, ...state });
    },
  };
}

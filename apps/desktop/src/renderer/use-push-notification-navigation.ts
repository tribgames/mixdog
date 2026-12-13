// Navigation that arrives from OUTSIDE the running app: a tapped push
// notification, or a `mixdog://session/<id>` link. The service worker focuses
// an existing window and names the session over postMessage, launches one at <scope>?session=… when nothing was
// running, and parks the tap either way. All three land here, and each is
// consumed exactly once.
import { useEffect, useRef } from 'react';

import { nativeAppInfo } from '../shared/native-app';
import { showDesktopToast } from './desktop-toasts';
import { t } from './i18n';
import type { NotificationTap, PushHostEnvironment } from './push-notification-bridge';
import { isRemoteBrowserRenderer } from './remote-ui-projection';
import { OPEN_SESSION_LINK_EVENT } from './session-link-events';
import { logViewChange, shownView } from './view-change-log';

// The relay push helpers (pairing keys, saved PCs, sealing) load on the first tap or parked-tap check: a desktop window only
// reaches them through a worker message or a launch URL, neither of which it has at boot.
const pushBridge = () => import('./push-notification-bridge');

/** What opened a session from outside the page (logged, view-change-log.ts); null for a link clicked in the page. */
type OutsideOpen = 'notification-open' | 'link-open' | null;

const PUSH_OPEN_SESSION_MESSAGE = 'mixdog:open-session';
/** A tapped notification is about the newest reply: the pane showing that
 *  session returns to its latest row even when it was already open and the
 *  reader had scrolled up (a fresh entry anchors at the end on its own). */
export const NOTIFICATION_JUMP_LATEST_EVENT = 'mixdog:notification-jump-latest';

function requestJumpToLatest(sessionId: string): void {
  if (typeof window === 'undefined' || !sessionId) return;
  window.dispatchEvent(new window.CustomEvent(NOTIFICATION_JUMP_LATEST_EVENT, { detail: sessionId }));
}

export function usePushNotificationNavigation({
  ready,
  openSession,
  focusDesktopSession,
  switchHost = (url) => window.location.assign(url),
  hostEnvironment,
  hasSession,
}: {
  /** The catalog has to exist before a session id can resolve to a tab. */
  ready: boolean;
  openSession(sessionId: string): void;
  /** Reveals the session's open tab; false when none is open. */
  focusDesktopSession(sessionId: string): boolean;
  /** Moves this app to another paired PC's route (the PC switcher's way). */
  switchHost?(url: string): void;
  /** Test seam for the paired-PC lookup (push-notification-bridge.ts). */
  hostEnvironment?: PushHostEnvironment;
  /** Whether the loaded catalog still has the session; absent = open anything. */
  hasSession?(sessionId: string): boolean;
}): void {
  const routeRef = useRef({ switchHost, hostEnvironment });
  routeRef.current = { switchHost, hostEnvironment };
  const hasSessionRef = useRef(hasSession);
  hasSessionRef.current = hasSession;
  const openRef = useRef((sessionId: string, _link?: boolean, _cause?: OutsideOpen) => openSession(sessionId));
  openRef.current = (sessionId: string, link = false, cause: OutsideOpen = null) => {
    // A session the loaded catalog no longer has (deleted since the
    // notification) is consumed here: the window is already forward, and
    // opening it would only make an empty "Untitled session" tab. A link may
    // name another PC's session, so the user is told why nothing opened.
    if (hasSessionRef.current && !hasSessionRef.current(sessionId)) {
      if (link) showDesktopToast(t('Session not found on this PC.'), 'warn');
      return;
    }
    if (cause) logViewChange(cause, `session:${sessionId}`);
    openSession(sessionId);
    if (!link) requestJumpToLatest(sessionId);
  };
  const readyRef = useRef(ready);
  readyRef.current = ready;
  // A session for this PC that lands before the catalog exists waits here
  // instead of being dropped on the floor.
  const deferred = useRef<{ sessionId: string; link: boolean; cause: OutsideOpen } | null>(null);
  const openHere = (sessionId: string, link: boolean, cause: OutsideOpen): void => {
    if (readyRef.current) openRef.current(sessionId, link, cause);
    else deferred.current = { sessionId, link, cause };
  };
  const deliver = (tap: NotificationTap): void => {
    void pushBridge().then(({ routeNotificationTap }) => {
      const route = routeNotificationTap(tap, routeRef.current.hostEnvironment);
      if (route.action === 'open') openHere(route.sessionId, false, 'notification-open');
      else if (route.action === 'switch') routeRef.current.switchHost?.(route.url);
    });
  };
  const deliverRef = useRef(deliver);
  deliverRef.current = deliver;
  // A conversation whose tab is not open (a bot chat or room never opened this
  // run, a closed task or sub-agent session) is opened like any other tap, once
  // the catalog can resolve it.
  const focusDesktop = (sessionId: string, link: boolean, cause: OutsideOpen): void => {
    // The newest accepted click wins: an older one still waiting for the
    // catalog must not open over it later.
    deferred.current = null;
    const from = shownView();
    if (focusDesktopSession(sessionId)) {
      if (cause) logViewChange(cause, `session:${sessionId}`, from);
      if (!link) requestJumpToLatest(sessionId);
    } else openHere(sessionId, link, cause);
  };
  const focusDesktopRef = useRef(focusDesktop);
  focusDesktopRef.current = focusDesktop;

  // Listening does NOT wait for readiness: the worker posts the instant it
  // focuses this window, which on a phone is routinely before the app has
  // finished rebuilding itself.
  useEffect(() => {
    if (typeof navigator === 'undefined' || !('serviceWorker' in navigator)) {
      return undefined;
    }
    const onMessage = (event: MessageEvent) => {
      const data = event.data as { type?: unknown; sessionId?: unknown; hostId?: unknown } | null;
      if (!data || data.type !== PUSH_OPEN_SESSION_MESSAGE) return;
      const sessionId = typeof data.sessionId === 'string' ? data.sessionId : '';
      if (!sessionId) return;
      const tap = { sessionId, hostId: typeof data.hostId === 'string' ? data.hostId : '' };
      // This document is handling the tap, so the worker's parked copy must
      // not reopen it on a later launch.
      void pushBridge().then((bridge) => bridge.clearNotificationClick());
      deliverRef.current(tap);
    };
    navigator.serviceWorker.addEventListener('message', onMessage);
    return () => navigator.serviceWorker.removeEventListener('message', onMessage);
  }, []);

  // The phone app's native shell reports taps (and Allow / Deny, resolved by
  // the bridge) the same way the worker does: by naming the session. Only the
  // phone app has that shell; the bridge queues what arrives before this subscribes.
  // biome-ignore lint/correctness/useExhaustiveDependencies: subscribed once; openHere reads only refs, so the mount's copy acts like the latest
  useEffect(() => {
    if (!nativeAppInfo()) return undefined;
    let unsubscribe: (() => void) | null = null;
    let mounted = true;
    void import('./native-push-bridge').then(({ subscribeNativeNotificationActions }) => {
      if (!mounted) return;
      unsubscribe = subscribeNativeNotificationActions(({ sessionId }) => {
        // The native bridge already matched the action to this page's host.
        openHere(sessionId, false, 'notification-open');
      });
    });
    return () => {
      mounted = false;
      unsubscribe?.();
    };
  }, []);

  // A desktop click reveals the session's tab when it is open and opens the
  // session otherwise; it never takes the phone's host-routing path.
  useEffect(() => {
    if (typeof window === 'undefined') return undefined;
    return window.mixdogDesktop?.onNotificationOpenSession?.((sessionId) => {
      if (sessionId) focusDesktopRef.current(sessionId, false, 'notification-open');
    });
  }, []);

  // A `mixdog://session/<id>` link, handed over by the OS or clicked in a
  // transcript, takes the same path. It only navigates: nothing is created,
  // sent or resumed.
  useEffect(() => {
    if (typeof window === 'undefined') return undefined;
    const follow = (sessionId: string, cause: OutsideOpen) => {
      if (sessionId) focusDesktopRef.current(sessionId, true, cause);
    };
    const followClicked = (event: Event) =>
      follow(String((event as CustomEvent<{ sessionId?: unknown }>).detail?.sessionId || ''), null);
    window.addEventListener(OPEN_SESSION_LINK_EVENT, followClicked);
    const unsubscribe = window.mixdogDesktop?.onSessionLinkOpen?.((sessionId) => follow(sessionId, 'link-open'));
    return () => {
      window.removeEventListener(OPEN_SESSION_LINK_EVENT, followClicked);
      unsubscribe?.();
    };
  }, []);

  // A launch from a tap (the URL) or a tap only the worker remembers (parked)
  // is routed at once, before this PC's catalog exists.
  useEffect(() => {
    if (typeof window === 'undefined') return;
    const url = new URL(window.location.href);
    const sessionId = url.searchParams.get('session') || '';
    if (sessionId) {
      const hostId = url.searchParams.get('host') || '';
      // Dropped from the address bar before navigating: a later reload must not
      // yank the user back to the session this notification was about.
      url.searchParams.delete('session');
      url.searchParams.delete('host');
      window.history.replaceState(null, '', `${url.pathname}${url.search}${url.hash}`);
      void pushBridge().then((bridge) => bridge.clearNotificationClick());
      deliverRef.current({ sessionId, hostId });
      return;
    }
    // Neither route delivered it: the phone rebuilt the app around the tap and
    // the worker's parked copy is the only surviving record. Only a browser page
    // has that worker (main.tsx registers it); a desktop window parks nothing.
    if (!isRemoteBrowserRenderer()) return;
    void pushBridge()
      .then((bridge) => bridge.claimNotificationClick())
      .then((parked) => {
        if (parked) deliverRef.current(parked);
      });
  }, []);

  useEffect(() => {
    if (!ready) return;
    const held = deferred.current;
    deferred.current = null;
    if (held) openRef.current(held.sessionId, held.link, held.cause);
  }, [ready]);
}

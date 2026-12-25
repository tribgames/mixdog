// The browser pane's place in the workspace (BrowserPane.lazy.tsx): following
// the agent's tab, Escape out of the expanded view, and the main tab's page
// report for persistence.
import { type RefObject, useEffect, useMemo, useState } from 'react';
import { createBrowserAgentFollow } from './browser-agent-follow';
import type { BrowserPageElement } from './browser-page-client';
import { onBrowserPaneRevealed } from './browser-page-request';
import { useMobileBack } from './mobile-back';

/** The shown tab follows the page the agent drives (see browser-agent-follow). */
export function useBrowserAgentFollow(sessionId: string, webviewRef: RefObject<BrowserPageElement | null>) {
  const agentFollow = useMemo(
    () =>
      // The tab may close before this lands; the follower retries a failure.
      createBrowserAgentFollow((tabId, follow) => webviewRef.current?.selectTab(tabId, follow)),
    [webviewRef]
  );
  useEffect(() => onBrowserPaneRevealed(sessionId, agentFollow.resume), [sessionId, agentFollow]);
  useEffect(() => {
    const view = webviewRef.current;
    return view ? agentFollow.attach(view) : undefined;
  }, [webviewRef, agentFollow]);
}

/** What waits for the person: an approval not yet answered, and a dialog that blocks the app. */
const WAITS_FOR_PERSON = '.approval-prompt:not([data-settled]), [aria-modal="true"], dialog[open]';

/** Whether the session's page is in element fullscreen (a video's own button):
 *  the host made the window fullscreen and the pane fills it until the page
 *  leaves; Esc is handled there, not by the page or this pane. The pane covers
 *  the whole app then, so the page leaves for what waits for the person. */
export function useBrowserFullscreen(sessionId: string, pane: RefObject<HTMLElement | null>): boolean {
  const [fullscreen, setFullscreen] = useState(false);
  useEffect(
    () =>
      window.mixdogDesktop?.onBrowserFullscreenChanged?.((change) => {
        if (change.sessionId === sessionId) setFullscreen(change.active);
      }),
    [sessionId]
  );
  useEffect(() => {
    if (!fullscreen) return undefined;
    const look = () => {
      const waits = [...document.querySelectorAll(WAITS_FOR_PERSON)].some(
        (asking) => !pane.current?.contains(asking) && asking.checkVisibility({ visibilityProperty: true })
      );
      if (waits) void window.mixdogDesktop?.browserLeaveFullscreen?.(sessionId).catch(() => {});
    };
    const changes = new MutationObserver(look);
    changes.observe(document.body, { subtree: true, childList: true, attributes: true });
    look();
    // The pane cannot rise over the title bar from where it stands: the bar goes.
    document.documentElement.dataset.pageFullscreen = '';
    return () => {
      changes.disconnect();
      delete document.documentElement.dataset.pageFullscreen;
    };
  }, [fullscreen, sessionId, pane]);
  return fullscreen;
}

/** Escape restores an expanded pane (not while a dialog over it is open). */
export function useEscapeRestore(enabled: boolean, onToggleExpanded: (() => void) | undefined) {
  useMobileBack(enabled && Boolean(onToggleExpanded), () => onToggleExpanded?.());
  useEffect(() => {
    if (!enabled || !onToggleExpanded) return undefined;
    const onEscape = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented || event.isComposing) return;
      event.preventDefault();
      onToggleExpanded();
    };
    window.addEventListener('keydown', onEscape);
    return () => window.removeEventListener('keydown', onEscape);
  }, [enabled, onToggleExpanded]);
}

/** A main tab reports its page's address and title for persistence. */
export function useMainTabPageReport(
  mainTab: boolean,
  currentUrl: string,
  title: string,
  onPageChange: ((url: string, title: string) => void) | undefined
) {
  // biome-ignore lint/correctness/useExhaustiveDependencies: onPageChange is a fresh callback per parent render; the page reports only when its address or title changes.
  useEffect(() => {
    if (mainTab && currentUrl) onPageChange?.(currentUrl, title);
  }, [mainTab, currentUrl, title]);
}

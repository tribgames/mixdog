import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';

import type { DesktopUpdaterState, SessionSnapshot } from '../../shared/contract';

import { isSshConnectionWindow } from '../desktop-connection';
import type { CapabilityApi, CapabilityCategory } from './capability-data';

// The updater is this PC's: a server window neither reads nor checks it.
const serverWindow = isSshConnectionWindow();

/** The session snapshot and updater state, received from the first opening on. A hidden panel keeps receiving
 *  but publishes to React only while shown; reopening adopts the latest value before it paints. */
export function useSettingsFeeds(api: CapabilityApi, active: boolean) {
  const [hasOpened, setHasOpened] = useState(active);
  if (active && !hasOpened) setHasOpened(true);
  const activeRef = useRef(active);
  activeRef.current = active;
  const [liveSnapshot, setLiveSnapshot] = useState<SessionSnapshot>(null);
  const [updaterState, setUpdaterState] = useState<DesktopUpdaterState>({ status: 'disabled' });
  const latestSnapshot = useRef(liveSnapshot);
  const latestUpdaterState = useRef(updaterState);
  useLayoutEffect(() => {
    if (!active) return;
    setLiveSnapshot(latestSnapshot.current);
    setUpdaterState(latestUpdaterState.current);
  }, [active]);
  const publishUpdaterState = useCallback((next: DesktopUpdaterState) => {
    latestUpdaterState.current = next;
    if (activeRef.current) setUpdaterState(next);
  }, []);
  useEffect(() => {
    if (!hasOpened) return;
    let live = true;
    const receive = (snapshot: SessionSnapshot) => {
      if (!live) return;
      latestSnapshot.current = snapshot;
      if (activeRef.current) setLiveSnapshot(snapshot);
    };
    void api
      .getSnapshot?.()
      .then(receive)
      .catch(() => {});
    const unsubscribe = api.subscribeState?.(receive);
    return () => {
      live = false;
      unsubscribe?.();
    };
  }, [api, hasOpened]);
  useEffect(() => {
    if (!hasOpened || serverWindow) return;
    let live = true;
    const receive = (next: DesktopUpdaterState) => {
      if (live) publishUpdaterState(next);
    };
    void api
      .getUpdaterState?.()
      .then(receive)
      .catch(() => {});
    const unsubscribe = api.subscribeUpdaterState?.(receive);
    return () => {
      live = false;
      unsubscribe?.();
    };
  }, [api, hasOpened, publishUpdaterState]);
  return { liveSnapshot, updaterState, publishUpdaterState };
}

/** Each panel's last drawn height: a panel that has to show its cold-open
 *  placeholder again holds that height instead of a default. */
const drawnPanelHeights = new Map<CapabilityCategory, number>();

export function useDrawnPanelHeight(category: CapabilityCategory) {
  const contentRef = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const content = contentRef.current;
    if (!content || typeof ResizeObserver === 'undefined') return undefined;
    const note = () => {
      // A placeholder's or a hidden panel's height is not the page's.
      if (content.offsetHeight > 0 && !content.querySelector('.settings-panel-placeholder')) {
        drawnPanelHeights.set(category, content.offsetHeight);
      }
    };
    const observer = new ResizeObserver(note);
    observer.observe(content);
    return () => observer.disconnect();
  }, [category]);
  return { contentRef, reservedHeight: drawnPanelHeights.get(category) };
}

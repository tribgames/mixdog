import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';

import type { DesktopUpdaterState, SessionSnapshot } from '../../shared/contract';

import { isSshConnectionWindow } from '../desktop-connection';
import type { CapabilityApi } from './capability-data';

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

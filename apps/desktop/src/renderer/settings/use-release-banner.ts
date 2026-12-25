import { useCallback, useEffect, useState } from 'react';

import { readStoredPaneLayout } from '../pane-workspace-storage';
import { useStarterGuideBlocking } from '../starter-guide-gate';
import { afterStartupReads } from '../startup-reads';
import type { ChangelogRelease } from './changelog';
import { markWhatsNewSeen, peekWhatsNew, reportWhatsNew, type WhatsNewStatus } from './whats-new';

type BannerModule = Pick<typeof import('./ReleaseBanner'), 'ReleaseBanner' | 'prepareReleaseBanner'>;

const loadReleaseBanner = (): Promise<BannerModule> => import('./ReleaseBanner');

/** The shell ran on this device before this page loaded. A phone kept no mark of the versions it ran until its first one
 *  with a banner; the pane layout every run leaves behind (its next start drops it) tells it from a new install. */
const RAN_BEFORE = (() => {
  try {
    return readStoredPaneLayout(window.localStorage) !== null;
  } catch {
    return false;
  }
})();

// Main keeps an update pending (bootContext.afterUpdate) on every launch until told that its banner was closed or
// followed. A phone has no main process.
const updatePending = () => window.mixdogDesktop?.bootContext?.afterUpdate === true;

function readWhatsNewStatus(version: string, ranBefore: boolean): WhatsNewStatus {
  try {
    const followsUpdate = window.mixdogDesktop?.bootContext ? updatePending() : ranBefore;
    return peekWhatsNew(window.localStorage, version, followsUpdate);
  } catch {
    return 'storage-unavailable';
  }
}

function acknowledgeUpdate(version: string): void {
  if (updatePending()) window.mixdogDesktop?.acknowledgeWhatsNew?.(version);
}

function markSeen(version: string): void {
  try {
    markWhatsNewSeen(window.localStorage, version);
  } catch {
    markWhatsNewSeen(undefined, version);
  }
  acknowledgeUpdate(version);
}

/** The running version's banner after an update, once the starter guide leaves the window and the start is over, until it
 *  is retired: closed, or followed to the notes or to a place. */
export function useReleaseBanner(
  version: string,
  load: () => Promise<BannerModule> = loadReleaseBanner,
  ranBefore = RAN_BEFORE
) {
  const [status] = useState(() => readWhatsNewStatus(version, ranBefore));
  const [state, setState] = useState<(BannerModule & { release: ChangelogRelease }) | 'waiting' | 'done'>('waiting');
  const guideOpen = useStarterGuideBlocking();
  const waiting = status === 'pending' && state === 'waiting';
  useEffect(() => {
    if (status === 'pending') return;
    // Already closed (the stored mark matches): only main's record lags.
    if (status === 'current' || status === 'already-shown') acknowledgeUpdate(version);
    reportWhatsNew('skipped', version, { reason: status });
  }, [status, version]);
  useEffect(() => {
    if (!waiting || guideOpen) return undefined;
    let cancelled = false;
    const cancelStart = afterStartupReads(() => {
      reportWhatsNew('taken', version);
      load()
        .then(async (module) => {
          const release = await module.prepareReleaseBanner();
          if (cancelled) return;
          if (release) {
            setState({ ...module, release });
            reportWhatsNew('shown', version);
            return;
          }
          // This version has no changelog section; retrying could never show one.
          setState('done');
          markSeen(version);
          reportWhatsNew('skipped', version, { reason: 'no-section' });
        })
        .catch((error: unknown) => reportWhatsNew('failed', version, { error }));
    });
    return () => {
      cancelled = true;
      cancelStart();
    };
  }, [waiting, guideOpen, version, load]);
  const retire = useCallback(() => {
    setState('done');
    markSeen(version);
  }, [version]);
  return { shown: typeof state === 'string' ? null : state, retire };
}

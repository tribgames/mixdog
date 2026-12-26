import { useCallback, useEffect, useState } from 'react';

import { compareSemver } from '../../shared/core-src/runtime/shared/semver.mjs';
import { isSshConnectionWindow } from '../desktop-connection';
import { readStoredPaneLayout } from '../pane-workspace-storage';
import { atNextConnection, noteShownOnce, useCoreHeard, useShownOnce } from '../shown-once';
import { useStarterGuideBlocking } from '../starter-guide-gate';
import { afterStartupReads } from '../startup-reads';
import type { ChangelogRelease } from './changelog';
import { markWhatsNewSeen, peekWhatsNew, reportWhatsNew, type WhatsNewStatus } from './whats-new';

type NewsModule = Pick<typeof import('./ReleaseBanner'), 'ReleaseBanner' | 'ReleasePopup' | 'prepareReleaseBanner'>;

const loadNews = (): Promise<NewsModule> => import('./ReleaseBanner');

/** The shell ran on this device before this page loaded. A phone kept no mark of the versions it ran until its first one
 *  with a banner; the pane layout every run leaves behind (its next start drops it) tells it from a new install. */
const RAN_BEFORE = (() => {
  try {
    return readStoredPaneLayout(window.localStorage) !== null;
  } catch {
    return false;
  }
})();

// Main keeps an update pending (bootContext.afterUpdate) on every launch until told that its news were closed or
// followed. A phone has no main process.
const updatePending = () => window.mixdogDesktop?.bootContext?.afterUpdate === true;

function readWhatsNewStatus(version: string, ranBefore: boolean): WhatsNewStatus {
  // The news are of this PC's app, and its own window has them; what was seen there the server's core does not know.
  if (isSshConnectionWindow()) return 'server-window';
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

/** The running version's news after an update, once the starter guide leaves the window and the start is over, until
 *  they are retired: closed, or followed to the notes or to a place, here or at another client of the core. */
export function useReleaseBanner(version: string, load: () => Promise<NewsModule> = loadNews, ranBefore = RAN_BEFORE) {
  const [status] = useState(() => readWhatsNewStatus(version, ranBefore));
  const [state, setState] = useState<(NewsModule & { release: ChangelogRelease }) | 'waiting' | 'done'>('waiting');
  const guideOpen = useStarterGuideBlocking();
  const { releaseSeen } = useShownOnce();
  const heard = useCoreHeard();
  const updated = status === 'pending';
  const seenElsewhere = updated && state !== 'done' && releaseSeen !== '' && compareSemver(version, releaseSeen) <= 0;
  const waiting = updated && state === 'waiting' && !seenElsewhere;
  useEffect(() => {
    if (updated) return;
    // Already closed (the stored mark matches): only main's record lags.
    if (status === 'current' || status === 'already-shown') acknowledgeUpdate(version);
    reportWhatsNew('skipped', version, { reason: status });
  }, [updated, status, version]);
  const skip = useCallback(
    (reason: string) => {
      setState('done');
      markSeen(version);
      reportWhatsNew('skipped', version, { reason });
    },
    [version]
  );
  useEffect(() => {
    if (seenElsewhere) skip('seen-elsewhere');
  }, [seenElsewhere, skip]);
  useEffect(() => {
    if (!waiting || guideOpen || !heard) return undefined;
    let cancelled = false;
    let stop = () => {};
    const take = () => {
      stop();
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
          skip('no-section');
        })
        .catch((error: unknown) => {
          reportWhatsNew('failed', version, { error });
          if (!cancelled) stop = atNextConnection(take);
        });
    };
    stop = afterStartupReads(take);
    return () => {
      cancelled = true;
      stop();
    };
  }, [waiting, guideOpen, heard, version, load, skip]);
  const retire = useCallback(() => {
    setState('done');
    markSeen(version);
    noteShownOnce('releaseSeen', version);
  }, [version]);
  return {
    shown: typeof state === 'string' || seenElsewhere ? null : state,
    /** This start follows an update, whatever became of its news. */
    updated,
    /** News of an update are still to come. */
    waiting,
    retire,
  };
}

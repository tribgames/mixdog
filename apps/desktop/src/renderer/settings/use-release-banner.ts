import { useCallback, useEffect, useState } from 'react';

import { compareSemver } from '../../shared/core-src/runtime/shared/semver.mjs';
import { readStoredPaneLayout } from '../pane-workspace-storage';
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

/** On a phone: the PC's own window had these news closed already. */
async function closedOnPc(version: string): Promise<boolean> {
  try {
    const seen = (await window.mixdogDesktop?.readHostDisplayPreferences?.())?.seenVersion;
    return Boolean(seen && compareSemver(version, seen) <= 0);
  } catch {
    return false;
  }
}

/** The running version's news after an update, once the starter guide leaves the window and the start is over, until
 *  they are retired: closed, or followed to the notes or to a place. */
export function useReleaseBanner(version: string, load: () => Promise<NewsModule> = loadNews, ranBefore = RAN_BEFORE) {
  const [status] = useState(() => readWhatsNewStatus(version, ranBefore));
  const [state, setState] = useState<(NewsModule & { release: ChangelogRelease }) | 'waiting' | 'done'>('waiting');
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
    const skip = (reason: string) => {
      setState('done');
      markSeen(version);
      reportWhatsNew('skipped', version, { reason });
    };
    const cancelStart = afterStartupReads(() => {
      reportWhatsNew('taken', version);
      Promise.all([load(), closedOnPc(version)])
        .then(async ([module, closed]) => {
          if (cancelled) return;
          if (closed) {
            skip('closed-on-pc');
            return;
          }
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
          if (!cancelled) setState('done');
        });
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
  return {
    shown: typeof state === 'string' ? null : state,
    /** News of an update are still to come. */
    waiting,
    retire,
  };
}

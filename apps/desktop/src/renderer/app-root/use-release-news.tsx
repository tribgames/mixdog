import { type ReactNode, useEffect, useRef, useState, useSyncExternalStore } from 'react';

import { appVersion } from '../app-meta';
import { deferredModule } from '../deferred-module';
import { subscribeDrawerDismiss } from '../drawer-intent';
import { registerElements } from '../element-registry';
import { t } from '../i18n';
import { type ChangelogRelease, websitePage } from '../settings/changelog';
import { hasOpenModal, subscribeModals } from '../settings/dialog-modality';
import type { SettingsCategory } from '../settings/settings-items';
import { useReleaseBanner } from '../settings/use-release-banner';
import { subscribeTitleBarDim } from '../titlebar-dim';
import { useModuleOpenRequest } from '../use-module-open-request';
import { useStableEvent } from '../use-stable-event';
import { useAtRest } from './at-rest';
import { type ReleaseWays, useReleasePlaces } from './release-places';
import { useStatsQuestion } from './use-stats-question';

const notesDialogModule = deferredModule(() => import('../settings/whats-new-dialog'));

type NewsModule = NonNullable<ReturnType<typeof useReleaseBanner>['shown']>;

/** What stands over the window: the popup of an update, its notes, or those of the updates before. */
type Over =
  | { kind: 'popup'; news: NewsModule; leaving: boolean }
  | {
      kind: 'notes';
      Dialog: typeof import('../settings/whats-new-dialog').default;
      release: ChangelogRelease;
      /** They took the popup's place, not the small card's. */
      fromPopup: boolean;
    }
  | { kind: 'earlier'; Dialog: typeof import('../settings/changelog-dialog').default; fromPopup: boolean };

const faded = (over: Over | null): Over | null => (over?.kind === 'popup' ? { ...over, leaving: true } : over);

/** The panel is dismissed, or a dialog comes over the window. */
function subscribeLeaving(listener: () => void): () => void {
  const stops = [subscribeDrawerDismiss(listener), subscribeTitleBarDim(listener)];
  return () => {
    for (const stop of stops) stop();
  };
}

/** The panes' docks that stand open: the files can have opened in one. */
const openDocks = registerElements('.pane-side-dock[data-open="true"]', ['data-open']);

/** Calls `back` as the last open dock closes. */
function onDocksClosed(back: () => void): () => void {
  let open = openDocks.list().length > 0;
  return openDocks.subscribe(() => {
    const was = open;
    open = openDocks.list().length > 0;
    if (was && !open) back();
  });
}

/** The running version's news after an update. New features come in a popup once, whose place the question about the
 *  statistics takes; a version that only mends leaves a small card at the left panel's foot, and a mark in the rail while
 *  that panel is closed. Both lead to the notes. */
export function useReleaseNews({
  panelOpen,
  openPanel,
  place,
  settingsOpen,
  onboardingActive,
  openSettings,
  cancelSettingsOpen,
  ways,
  focusComposer,
}: {
  panelOpen: boolean;
  openPanel(): void;
  /** What the panel and the workspace show: another one means the user went elsewhere. */
  place: string;
  settingsOpen: boolean;
  onboardingActive: boolean;
  openSettings(page: SettingsCategory): void;
  cancelSettingsOpen(): void;
  /** The places of the workspace an item of the popup can lead to. */
  ways: ReleaseWays;
  /** Where the keyboard goes when what it stood on is gone. */
  focusComposer(): void;
}) {
  const { shown, updated, waiting, retire } = useReleaseBanner(appVersion());
  const popup = shown?.release.items.length ? shown : null;
  const card = popup ? null : shown;
  const [over, setOver] = useState<Over | null>(null);
  const uncovered = !useSyncExternalStore(subscribeModals, hasOpenModal, hasOpenModal);
  const free = uncovered && !settingsOpen && !onboardingActive && !over;
  /** The place “Go there” led to, until the person is back from it. */
  const [visiting, setVisiting] = useState('');
  const updateStart = card ? 'mended' : null;
  const { prepare, want, askInPlace, question } = useStatsQuestion({
    free: free && !waiting && !popup && !visiting,
    start: updated ? updateStart : 'plain',
    focusComposer,
  });
  const comes = useAtRest(Boolean(popup) && free);
  useEffect(() => {
    if (!popup || !comes) return;
    setOver({ kind: 'popup', news: popup, leaving: false });
    prepare();
  }, [popup, comes, prepare]);
  const closedElsewhere = !popup && over?.kind === 'popup' && !over.leaving;
  useEffect(() => {
    if (!closedElsewhere) return;
    setOver(faded);
    focusComposer();
  }, [closedElsewhere, focusComposer]);

  const { request: requestNotes, cancel: cancelNotes } = useModuleOpenRequest({
    // Never at hand: each opening waits for its notes to be parsed.
    module: {
      peek: () => null,
      load: async () => {
        const { prepareWhatsNew } = await notesDialogModule.load();
        if (shown) await prepareWhatsNew(shown.release);
      },
    },
    waits: () => true,
    opened: settingsOpen,
    subscribeDismiss: subscribeLeaving,
  });
  // biome-ignore lint/correctness/useExhaustiveDependencies: a new place is the trigger.
  useEffect(() => cancelNotes, [cancelNotes, place]);
  const openNotes = () => {
    cancelSettingsOpen();
    requestNotes(() => {
      const loaded = notesDialogModule.peek();
      if (!loaded || !shown) return;
      setOver({ kind: 'notes', Dialog: loaded.default, release: shown.release, fromPopup: Boolean(popup) });
      retire();
    });
  };
  const openEarlier = (release: ChangelogRelease) => {
    void import('../settings/changelog-dialog')
      .then(async (module) => {
        await module.prepareChangelog(release.version);
        setOver((current) =>
          current?.kind === 'notes'
            ? { kind: 'earlier', Dialog: module.default, fromPopup: current.fromPopup }
            : current
        );
      })
      .catch(() => undefined);
  };
  const closeNotes = useStableEvent(() => {
    const asks = over !== null && over.kind !== 'popup' && over.fromPopup && askInPlace();
    setOver(null);
    if (!asks) focusComposer();
  });

  /** The popup fades from over what stands there. */
  const leave = () => {
    cancelNotes();
    retire();
    setOver(faded);
  };
  const closePopup = useStableEvent(() => {
    if (askInPlace()) {
      cancelNotes();
      retire();
      setOver(null);
      return;
    }
    leave();
    focusComposer();
  });

  const wayTo = useReleasePlaces(ways, openSettings);
  const placeOf = (open = '') => {
    const go = wayTo(open);
    if (!go) return null;
    const follow = () => {
      setVisiting(open);
      want();
      go();
    };
    return () => {
      if (over?.kind === 'popup' && over.leaving) return;
      // Browsers open a page only within the click; elsewhere the popup gives the page and the keyboard back first.
      if (websitePage(open)) follow();
      else setTimeout(follow);
      leave();
    };
  };
  useEffect(() => {
    if (!visiting) return undefined;
    const back = () => setVisiting('');
    // A phone back from another tab or app may tell only that it is seen again.
    const seen = () => document.visibilityState === 'visible' && back();
    window.addEventListener('focus', back);
    document.addEventListener('visibilitychange', seen);
    const stop = visiting === 'panel:files' ? onDocksClosed(back) : undefined;
    return () => {
      window.removeEventListener('focus', back);
      document.removeEventListener('visibilitychange', seen);
      stop?.();
    };
  }, [visiting]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: a new place is the trigger.
  useEffect(() => () => setVisiting((at) => (at === 'panel:files' ? '' : at)), [place]);
  const returnFromSettings = useStableEvent(() => {
    if (!visiting.startsWith('settings:')) return;
    setVisiting('');
    focusComposer();
  });
  useEffect(() => (settingsOpen ? returnFromSettings : undefined), [settingsOpen, returnFromSettings]);

  const marked = useRef(false);
  const openFromRail = useStableEvent(() => {
    marked.current = true;
    openPanel();
  });
  useEffect(() => {
    if (!panelOpen || !marked.current) return;
    marked.current = false;
    document.querySelector<HTMLElement>('.release-banner .release-glass')?.focus();
  }, [panelOpen]);

  const closeCard = () => {
    cancelNotes();
    retire();
    focusComposer();
  };

  let popups: ReactNode = question;
  if (over?.kind === 'popup') {
    const { ReleasePopup, release } = over.news;
    popups = (
      <ReleasePopup
        release={release}
        leaving={over.leaving}
        placeOf={placeOf}
        onNotes={openNotes}
        onClose={closePopup}
        onGone={() => setOver(null)}
      />
    );
  } else if (over?.kind === 'notes') {
    const { Dialog, release, fromPopup } = over;
    popups = (
      <Dialog release={release} follows={fromPopup} onEarlier={() => openEarlier(release)} onClose={closeNotes} />
    );
  } else if (over) {
    popups = <over.Dialog title={t('Earlier updates')} follows onClose={closeNotes} />;
  }
  return {
    card: card && <card.ReleaseBanner release={card.release} onNotes={openNotes} onClose={closeCard} />,
    /** The version the rail's mark names. */
    railVersion: card && !panelOpen ? card.release.version.slice(1) : undefined,
    openFromRail,
    cancelNotes,
    popups,
  };
}

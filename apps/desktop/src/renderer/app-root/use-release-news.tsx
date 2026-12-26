import { type ReactNode, useEffect, useRef, useState, useSyncExternalStore } from 'react';

import { appVersion } from '../app-meta';
import { deferredModule } from '../deferred-module';
import { subscribeDrawerDismiss } from '../drawer-intent';
import { t } from '../i18n';
import type { ChangelogRelease } from '../settings/changelog';
import { hasOpenModal, subscribeModals } from '../settings/dialog-modality';
import type { SettingsCategory } from '../settings/settings-items';
import { useReleaseBanner } from '../settings/use-release-banner';
import { subscribeTitleBarDim } from '../titlebar-dim';
import { useModuleOpenRequest } from '../use-module-open-request';
import { useStableEvent } from '../use-stable-event';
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

/** The panel is dismissed, or a dialog comes over the window. */
function subscribeLeaving(listener: () => void): () => void {
  const stops = [subscribeDrawerDismiss(listener), subscribeTitleBarDim(listener)];
  return () => {
    for (const stop of stops) stop();
  };
}

/** The running version's news after an update. New features come in a popup once; a version that only mends leaves a
 *  small card at the left panel's foot, and a mark in the rail while that panel is closed. Both lead to the notes. The
 *  question about the statistics takes the popup's place. */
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
  ways: Partial<ReleaseWays>;
  /** Where the keyboard goes when what it stood on is gone. */
  focusComposer(): void;
}) {
  const { shown, waiting, retire } = useReleaseBanner(appVersion());
  const popup = shown?.release.items.length ? shown : null;
  const card = popup ? null : shown;
  const [over, setOver] = useState<Over | null>(null);
  const uncovered = !useSyncExternalStore(subscribeModals, hasOpenModal, hasOpenModal);
  const free = uncovered && !settingsOpen && !onboardingActive && !over;
  const { prepare, askInPlace, question } = useStatsQuestion({
    free: free && !waiting && !popup,
    focusComposer,
  });
  useEffect(() => {
    if (!popup || !free) return;
    setOver({ kind: 'popup', news: popup, leaving: false });
    prepare();
  }, [popup, free, prepare]);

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
    setOver((current) => (current?.kind === 'popup' ? { ...current, leaving: true } : current));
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

  const followed = useRef(false);
  const placeOf = useReleasePlaces(ways, (page) => {
    followed.current = true;
    openSettings(page);
  });
  const follow = (go: () => void) => {
    leave();
    // The popup gives the page and the keyboard back first.
    setTimeout(go);
  };
  const returnFromSettings = useStableEvent(() => {
    if (!followed.current) return;
    followed.current = false;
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
        onFollow={follow}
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

import { type ComponentType, useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';

import { appVersion } from '../app-meta';
import { deferredModule } from '../deferred-module';
import { subscribeDrawerDismiss } from '../drawer-intent';
import type { ChangelogRelease } from '../settings/changelog';
import type { SettingsCategory } from '../settings/settings-items';
import { useReleaseBanner } from '../settings/use-release-banner';
import { subscribeTitleBarDim } from '../titlebar-dim';
import { useModuleOpenRequest } from '../use-module-open-request';
import { useStableEvent } from '../use-stable-event';

const notesDialogModule = deferredModule(() => import('../settings/whats-new-dialog'));
type NotesDialog = typeof import('../settings/whats-new-dialog').default;

/** The panel is dismissed, or a dialog comes over the window. */
function subscribeLeaving(listener: () => void): () => void {
  const stops = [subscribeDrawerDismiss(listener), subscribeTitleBarDim(listener)];
  return () => {
    for (const stop of stops) stop();
  };
}

/** The running version's news after an update: the banner for the left panel's foot, the rail's mark while that panel is
 *  closed, and the notes the banner leads to. */
export function useReleaseNews({
  panelOpen,
  openPanel,
  place,
  settingsOpen,
  openSettings,
  cancelSettingsOpen,
  focusComposer,
}: {
  panelOpen: boolean;
  openPanel(): void;
  /** What the panel and the workspace show: another one means the user went elsewhere. */
  place: string;
  settingsOpen: boolean;
  openSettings(page: SettingsCategory): void;
  cancelSettingsOpen(): void;
  /** Where the keyboard goes when the button it stood on is gone with the banner. */
  focusComposer(): void;
}) {
  const { shown, retire } = useReleaseBanner(appVersion());
  const [notes, setNotes] = useState<{ Dialog: NotesDialog; release: ChangelogRelease; item: number } | null>(null);
  const [ChangelogDialog, setChangelogDialog] = useState<ComponentType<{ onClose(): void }> | null>(null);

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
  const openNotes = (item: number) => {
    cancelSettingsOpen();
    requestNotes(() => {
      const loaded = notesDialogModule.peek();
      if (!loaded || !shown) return;
      setNotes({ Dialog: loaded.default, release: shown.release, item });
      retire();
    });
  };
  const closeNotes = useStableEvent(() => {
    setNotes(null);
    focusComposer();
  });
  const notesOpen = useStableEvent(() => notes !== null);
  const openChangelog = () => {
    void import('../settings/changelog-dialog')
      .then(async (module) => {
        await module.prepareChangelog();
        if (!notesOpen()) return;
        setNotes(null);
        setChangelogDialog(() => module.default);
      })
      .catch(() => undefined);
  };
  const closeChangelog = useStableEvent(() => {
    setChangelogDialog(null);
    focusComposer();
  });
  useEffect(() => {
    if (!ChangelogDialog) return undefined;
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') closeChangelog();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [ChangelogDialog, closeChangelog]);

  const followed = useRef(false);
  const openPage = (page: SettingsCategory) => {
    followed.current = true;
    retire();
    openSettings(page);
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
    document.querySelector<HTMLElement>('.release-banner-notes')?.focus();
  }, [panelOpen]);

  const close = () => {
    cancelNotes();
    retire();
    focusComposer();
  };
  return {
    banner: shown && (
      <shown.ReleaseBanner release={shown.release} onNotes={openNotes} onOpenPage={openPage} onClose={close} />
    ),
    /** The version the rail's mark names. */
    railVersion: shown && !panelOpen ? shown.release.version : undefined,
    openFromRail,
    cancelNotes,
    dialogs: (
      <>
        {notes &&
          createPortal(
            <notes.Dialog
              release={notes.release}
              item={notes.item}
              onClose={closeNotes}
              onViewAll={openChangelog}
            />,
            document.body
          )}
        {ChangelogDialog && createPortal(<ChangelogDialog onClose={closeChangelog} />, document.body)}
      </>
    ),
  };
}

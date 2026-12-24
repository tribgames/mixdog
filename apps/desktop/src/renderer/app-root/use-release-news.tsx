import { type ComponentType, useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';

import { appVersion } from '../app-meta';
import type { ChangelogRelease } from '../settings/changelog';
import type { SettingsCategory } from '../settings/settings-items';
import { useReleaseBanner } from '../settings/use-release-banner';
import { useStableEvent } from '../use-stable-event';

type NotesDialog = typeof import('../settings/whats-new-dialog').default;

/** The running version's news after an update: the banner for the left panel's foot, the rail's mark while that panel is
 *  closed, and the notes the banner leads to. */
export function useReleaseNews({
  panelOpen,
  openPanel,
  settingsOpen,
  openSettings,
  focusComposer,
}: {
  panelOpen: boolean;
  openPanel(): void;
  settingsOpen: boolean;
  openSettings(page: SettingsCategory): void;
  /** Where the keyboard goes when the button it stood on is gone with the banner. */
  focusComposer(): void;
}) {
  const { shown, retire } = useReleaseBanner(appVersion());
  const [notes, setNotes] = useState<{ Dialog: NotesDialog; release: ChangelogRelease; item: number } | null>(null);
  const [ChangelogDialog, setChangelogDialog] = useState<ComponentType<{ onClose(): void }> | null>(null);

  const openNotes = (item: number) => {
    if (!shown) return;
    const { release } = shown;
    void import('../settings/whats-new-dialog')
      .then(async (module) => {
        await module.prepareWhatsNew(release);
        setNotes({ Dialog: module.default, release, item });
        retire();
      })
      .catch(() => undefined);
  };
  const closeNotes = useStableEvent(() => {
    setNotes(null);
    focusComposer();
  });
  const openChangelog = () => {
    void import('../settings/changelog-dialog')
      .then(async (module) => {
        await module.prepareChangelog();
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

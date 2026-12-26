import { useEffect, useRef } from 'react';
import { appVersion } from '../app-meta';
import { t } from '../i18n';
import { IconButton } from '../ui/primitives';
import { type ChangelogRelease, selectWhatsNew } from './changelog';
import { loadReleases } from './changelog-source';
import { ReleaseNotesButton, releaseNumber } from './release-notes-button';
import { scrollPanelList } from './release-pages';
import './release-banner.css';

export { ReleasePopup } from './ReleasePopup';

/** The running version's section in the UI language. */
export async function prepareReleaseBanner(): Promise<ChangelogRelease | undefined> {
  return selectWhatsNew(await loadReleases(), appVersion());
}

/** What a version that only mends leaves at the foot of the left panel after an update (useReleaseBanner). */
export function ReleaseBanner({
  release,
  onNotes,
  onClose,
}: {
  release: ChangelogRelease;
  onNotes(): void;
  onClose(): void;
}) {
  const banner = useRef<HTMLElement>(null);
  useEffect(() => (banner.current ? scrollPanelList(banner.current) : undefined), []);
  return (
    <section
      ref={banner}
      className="release-banner"
      role="status"
      aria-label={t('Update {{version}}', { version: releaseNumber(release) })}
    >
      <ReleaseNotesButton release={release} onClick={onNotes} />
      <IconButton
        icon="close-small"
        size="sm"
        className="release-glass release-banner-close"
        label={t('Close')}
        onClick={onClose}
      />
    </section>
  );
}

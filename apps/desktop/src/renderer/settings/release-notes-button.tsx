import { t } from '../i18n';
import { MxIcon } from '../MxIcon';
import { Button } from '../ui/primitives';
import type { ChangelogRelease } from './changelog';
import './release-notes-button.css';

/** A release's number as a sentence names it. */
export const releaseNumber = ({ version }: ChangelogRelease): string => version.slice(1);

/** The way to the whole of a release, on its popup's picture and on the small card. */
export function ReleaseNotesButton({ release, onClick }: { release: ChangelogRelease; onClick(): void }) {
  const version = releaseNumber(release);
  const [before, after = ''] = t('See all of {{version}}', { version }).split(version);
  return (
    <Button variant="quiet" size="sm" className="release-glass" onClick={onClick}>
      <span>
        {before}
        <b>{version}</b>
        {after}
      </span>
      <MxIcon name="chevron-right" size={12} />
    </Button>
  );
}

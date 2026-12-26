import { t } from '../i18n';
import MarkdownBody from '../MarkdownBody';
import { parseStreamingMarkdownAst } from '../markdown-worker-client';
import { CopyControl } from '../transcript-primitives';
import { Dialog } from '../ui/dialog';
import { Button } from '../ui/primitives';
import type { ChangelogRelease } from './changelog';
import { releaseNumber } from './release-notes-button';
import './changelog-dialog.css';

/** Parses the notes, so the dialog opens fully rendered. */
export async function prepareWhatsNew(release: ChangelogRelease): Promise<void> {
  await parseStreamingMarkdownAst(release.body).catch(() => undefined);
}

/** The whole of a release, in words alone. */
export default function WhatsNewDialog({
  release,
  follows,
  onEarlier,
  onClose,
}: {
  release: ChangelogRelease;
  /** It takes the place of the update's popup. */
  follows: boolean;
  onEarlier(): void;
  onClose(): void;
}) {
  return (
    <Dialog
      size="small"
      title={t('Update {{version}}', { version: releaseNumber(release) })}
      follows={follows}
      left={
        <Button variant="quiet" onClick={onEarlier}>
          {t('Earlier updates')}
        </Button>
      }
      cancel={t('Close')}
      onClose={onClose}
    >
      <div className="markdown release-notes">
        <MarkdownBody text={release.body} copyControl={CopyControl} />
      </div>
    </Dialog>
  );
}

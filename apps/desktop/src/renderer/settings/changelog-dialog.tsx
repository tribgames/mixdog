import { ChevronRight } from 'lucide-react';
import { useId, useState } from 'react';
import { appVersion } from '../app-meta';
import { t } from '../i18n';
import MarkdownBody from '../MarkdownBody';
import { parseStreamingMarkdownAst } from '../markdown-worker-client';
import { CopyControl } from '../transcript-primitives';
import { Dialog } from '../ui/dialog';
import type { ChangelogRelease } from './changelog';
import { loadReleases } from './changelog-source';
import { releaseNumber } from './release-notes-button';
import './changelog-dialog.css';

let RELEASES: ChangelogRelease[] = [];

// Markdown parses off-thread; parse a release before it is shown so it opens
// fully rendered instead of growing a tick later.
const prepareRelease = (body: string) =>
  parseStreamingMarkdownAst(body).then(
    () => undefined,
    () => undefined
  );

/** Resolves once the initially expanded (newest) release is ready to paint. `before` leaves that version and the newer
 *  ones out. */
export const prepareChangelog = async (before?: string) => {
  const all = await loadReleases();
  RELEASES = before ? all.slice(all.findIndex(({ version }) => version === before) + 1) : all;
  if (RELEASES[0]) await prepareRelease(RELEASES[0].body);
};

export default function ChangelogDialog({
  title = t('Changelog'),
  follows = false,
  onClose,
}: {
  title?: string;
  /** It takes the place of another popup. */
  follows?: boolean;
  onClose(): void;
}) {
  const uid = useId();
  // Newest release starts expanded; the rest stay collapsed until opened.
  const [open, setOpen] = useState(() => new Set(RELEASES.slice(0, 1).map((release) => release.version)));
  const toggle = (release: ChangelogRelease) => {
    const { version } = release;
    if (open.has(version)) {
      setOpen((current) => new Set([...current].filter((item) => item !== version)));
      return;
    }
    void prepareRelease(release.body).then(() => setOpen((current) => new Set(current).add(version)));
  };
  return (
    <Dialog size="small" title={title} follows={follows} onClose={onClose}>
      <div className="settings-changelog-list">
        {RELEASES.map((release) => {
          const expanded = open.has(release.version);
          const bodyId = `${uid}-${release.version}`;
          return (
            <article key={release.version} className="settings-changelog-release">
              <h3>
                <button type="button" aria-expanded={expanded} aria-controls={bodyId} onClick={() => toggle(release)}>
                  <ChevronRight aria-hidden="true" size={14} className="settings-changelog-chevron" />
                  <span>{releaseNumber(release)}</span>
                  {release.date && <span className="settings-changelog-date">{release.date}</span>}
                  {release.version === `v${appVersion()}` && (
                    <span className="settings-changelog-current">{t('This interface version')}</span>
                  )}
                </button>
              </h3>
              {expanded && (
                <div id={bodyId} className="markdown release-notes">
                  <MarkdownBody text={release.body} copyControl={CopyControl} />
                </div>
              )}
            </article>
          );
        })}
      </div>
    </Dialog>
  );
}

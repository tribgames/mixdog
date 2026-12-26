import { ChevronRight } from 'lucide-react';
import { useId, useState } from 'react';
import { appVersion } from '../app-meta';
import MarkdownBody from '../MarkdownBody';
import { parseStreamingMarkdownAst } from '../markdown-worker-client';
import { t } from '../i18n';
import { CopyControl } from '../transcript-primitives';
import { Chip } from '../ui/chip';
import { Dialog } from '../ui/dialog';
import type { ChangelogRelease } from './changelog';
import { loadReleases } from './changelog-source';
import './changelog-dialog.css';

let RELEASES: ChangelogRelease[] = [];

// Markdown parses off-thread; parse a release before it is shown so it opens
// fully rendered instead of growing a tick later.
const prepareRelease = (body: string) =>
  parseStreamingMarkdownAst(body).then(
    () => undefined,
    () => undefined
  );

/** Resolves once the initially expanded (newest) release is ready to paint. */
export const prepareChangelog = async () => {
  RELEASES = await loadReleases();
  if (RELEASES[0]) await prepareRelease(RELEASES[0].body);
};

export default function ChangelogDialog({ onClose }: { onClose(): void }) {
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
    <Dialog size="middle" flush title={t('Changelog')} closeLabel={t('Close changelog')} onClose={onClose}>
      {/* biome-ignore lint/a11y/noNoninteractiveTabindex: scrollable region must be keyboard-focusable to scroll. */}
      <div className="settings-changelog-list" data-scrollable tabIndex={0}>
        {RELEASES.map((release) => {
          const expanded = open.has(release.version);
          const bodyId = `${uid}-${release.version}`;
          return (
            <article key={release.version} className="settings-changelog-release">
              <h4>
                <button type="button" aria-expanded={expanded} aria-controls={bodyId} onClick={() => toggle(release)}>
                  <ChevronRight aria-hidden="true" size={14} className="settings-changelog-chevron" />
                  <span>{release.version}</span>
                  {release.date && <span className="settings-changelog-date">{release.date}</span>}
                  {release.version === `v${appVersion()}` && <Chip tone="key">{t('This interface version')}</Chip>}
                </button>
              </h4>
              {expanded && (
                <div id={bodyId} className="markdown">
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

import { useLayoutEffect, useRef } from 'react';
import MarkdownBody from '../MarkdownBody';
import { parseStreamingMarkdownAst } from '../markdown-worker-client';
import { t } from '../i18n';
import { CopyControl } from '../transcript-primitives';
import { Dialog } from '../ui/dialog';
import { Button } from '../ui/primitives';
import type { ChangelogRelease } from './changelog';
import { ReleaseCopy, ReleasePicture } from './ReleaseBanner';
import './changelog-dialog.css';

/** Parses the notes, so the dialog opens fully rendered. */
export async function prepareWhatsNew(release: ChangelogRelease): Promise<void> {
  await parseStreamingMarkdownAst(release.body).catch(() => undefined);
}

/** The dialog may still change its size as it opens: until the reader moves, the notes stand at the banner's item. */
function useStandAtItem(item: number) {
  const listRef = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const list = listRef.current;
    const layer = list?.closest<HTMLElement>('[role="dialog"]');
    const items = list?.querySelectorAll<HTMLElement>('.release-item');
    if (!layer || !list || !items?.[item]) return undefined;
    const stand = new ResizeObserver(() => {
      list.scrollTop = items[item].offsetTop - items[0].offsetTop;
    });
    stand.observe(list);
    const release = () => stand.disconnect();
    const moves = ['wheel', 'pointerdown', 'keydown'];
    for (const move of moves) layer.addEventListener(move, release, { capture: true, passive: true });
    return () => {
      release();
      for (const move of moves) layer.removeEventListener(move, release, true);
    };
  }, [item]);
  return listRef;
}

export default function WhatsNewDialog({
  release,
  item,
  onClose,
  onViewAll,
}: {
  release: ChangelogRelease;
  /** The banner's item the notes open at. */
  item: number;
  onClose(): void;
  onViewAll(): void;
}) {
  const listRef = useStandAtItem(item);
  return (
    <Dialog
      size="middle"
      flush
      title={t('What’s new in {{version}}', { version: release.version })}
      onClose={onClose}
      left={
        <Button variant="quiet" onClick={onViewAll}>
          {t('View all changes')}
        </Button>
      }
      cancel={t('Close')}
    >
      {/* biome-ignore lint/a11y/noNoninteractiveTabindex: scrollable region must be keyboard-focusable to scroll. */}
      <div ref={listRef} className="settings-changelog-list" data-scrollable tabIndex={0}>
        {release.items.map((entry) => (
          <section key={entry.title} className="release-item">
            <ReleasePicture {...entry} />
            <ReleaseCopy {...entry} />
          </section>
        ))}
        {!release.items.length && (
          <section className="release-item">
            <ReleasePicture />
          </section>
        )}
        <article className="settings-changelog-release">
          {release.date && <span className="settings-changelog-date">{release.date}</span>}
          <div className="markdown">
            <MarkdownBody text={release.body} copyControl={CopyControl} />
          </div>
        </article>
      </div>
    </Dialog>
  );
}

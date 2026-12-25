import { type RefObject, useEffect, useId, useLayoutEffect, useRef } from 'react';
import MarkdownBody from '../MarkdownBody';
import { parseStreamingMarkdownAst } from '../markdown-worker-client';
import { t } from '../i18n';
import { scrimDismiss } from '../scrim-dismiss';
import { useMobileBack } from '../mobile-back';
import { acquireTitleBarDim } from '../titlebar-dim';
import { CopyControl } from '../transcript-primitives';
import { DialogCloseGlyphs } from '../ui/primitives';
import type { ChangelogRelease } from './changelog';
import { openModal } from './dialog-modality';
import { ReleaseCopy, ReleasePicture } from './ReleaseBanner';
import './changelog-dialog.css';

/** Parses the notes, so the dialog opens fully rendered. */
export async function prepareWhatsNew(release: ChangelogRelease): Promise<void> {
  await parseStreamingMarkdownAst(release.body).catch(() => undefined);
}

/** The dialog may still change its size as it opens: until the reader moves, the notes stand at the banner's item. */
function useStandAtItem(item: number, layerRef: RefObject<HTMLElement | null>) {
  useLayoutEffect(() => {
    const layer = layerRef.current;
    const list = layer?.querySelector<HTMLElement>('.settings-changelog-list');
    const items = layer?.querySelectorAll<HTMLElement>('.release-item');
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
  }, [item, layerRef]);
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
  const uid = useId();
  const closeRef = useRef<HTMLButtonElement>(null);
  const layerRef = useRef<HTMLDivElement>(null);
  useStandAtItem(item, layerRef);
  useMobileBack(true, onClose);
  useEffect(() => acquireTitleBarDim(), []);
  useEffect(() => {
    const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const release = layerRef.current ? openModal(layerRef.current) : () => {};
    closeRef.current?.focus();
    return () => {
      release();
      opener?.focus();
    };
  }, []);
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [onClose]);
  return (
    // Scrim click-to-dismiss; keyboard dismissal is the dialog's close button and Escape.
    <div ref={layerRef} className="settings-confirm-layer" {...scrimDismiss(onClose)}>
      <section
        className="settings-confirm-dialog settings-changelog-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby={`${uid}-title`}
        data-settings-nested-dialog
      >
        <header>
          <h3 id={`${uid}-title`}>{t('What’s new in {{version}}', { version: release.version })}</h3>
          <button ref={closeRef} type="button" aria-label={t('Close')} data-settings-nested-close onClick={onClose}>
            <DialogCloseGlyphs />
          </button>
        </header>
        {/* biome-ignore lint/a11y/noNoninteractiveTabindex: scrollable region must be keyboard-focusable to scroll. */}
        <div className="settings-changelog-list" data-scrollable tabIndex={0}>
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
        <footer>
          <button type="button" onClick={onViewAll}>
            {t('View all changes')}
          </button>
          <button type="button" onClick={onClose}>
            {t('Close')}
          </button>
        </footer>
      </section>
    </div>
  );
}

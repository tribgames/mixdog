import { type KeyboardEvent, type RefObject, useLayoutEffect, useRef, useState } from 'react';

import { appVersion, releasePictureUrl } from '../app-meta';
import { t } from '../i18n';
import { Button, IconButton } from '../ui/primitives';
import { useStableEvent } from '../use-stable-event';
import { type ChangelogRelease, DEFAULT_PICTURE, type ReleaseItem, selectWhatsNew } from './changelog';
import { loadReleases } from './changelog-source';
import type { SettingsCategory } from './settings-items';
import { useSettingsPages } from './use-settings-pages';
import './release-banner.css';

/** The running version's section in the UI language. */
export async function prepareReleaseBanner(): Promise<ChangelogRelease | undefined> {
  return selectWhatsNew(await loadReleases(), appVersion());
}

export function ReleasePicture({ picture = DEFAULT_PICTURE, alt = '' }: Pick<ReleaseItem, 'picture' | 'alt'>) {
  return <img className="release-picture" src={releasePictureUrl(picture)} alt={alt} loading="lazy" />;
}

export function ReleaseCopy({ title, text }: Pick<ReleaseItem, 'title' | 'text'>) {
  return (
    <div className="release-copy">
      <b>{title}</b>
      <p>{text}</p>
    </div>
  );
}

/** The strip of pages: the one a finger, a trackpad or an arrow leaves in sight is the page shown. */
function usePages(count: number, strip: RefObject<HTMLDivElement | null>) {
  const [shown, setShown] = useState(0);
  // The page an arrow's glide is on its way to: it counts as shown, so a second press goes on from there.
  const heading = useRef<number | null>(null);
  const turn = (step: number) => {
    const next = shown + step;
    if (!strip.current || next < 0 || next >= count) return;
    heading.current = next;
    setShown(next);
    strip.current.scrollTo({ left: next * strip.current.clientWidth });
  };
  const onScroll = () => {
    if (!strip.current?.clientWidth) return;
    const inSight = Math.round(strip.current.scrollLeft / strip.current.clientWidth);
    if (inSight === heading.current) heading.current = null;
    if (heading.current === null) setShown(inSight);
  };
  const takeOver = () => {
    heading.current = null;
  };
  return {
    shown,
    turn,
    stripProps: { onScroll, onWheel: takeOver, onTouchStart: takeOver, onPointerDown: takeOver },
  };
}

/** What the running version brings, at the foot of the left panel after an update (useReleaseBanner). */
export function ReleaseBanner({
  release,
  onNotes,
  onOpenPage,
  onClose,
}: {
  release: ChangelogRelease;
  /** Opens the notes at the item shown. */
  onNotes(index: number): void;
  onOpenPage(page: SettingsCategory): void;
  onClose(): void;
}) {
  const { version } = release;
  const items = release.items.length
    ? release.items
    : [{ title: t('New version v{{version}}', { version: version.slice(1) }), text: t('See what changed in this version.') }];
  const several = items.length > 1;
  const strip = useRef<HTMLDivElement>(null);
  const arrows = useRef<HTMLDivElement>(null);
  const dots = useRef<HTMLSpanElement>(null);
  const go = useRef<HTMLButtonElement>(null);
  const notes = useRef<HTMLButtonElement>(null);
  const { shown, turn, stripProps } = usePages(items.length, strip);
  const { has } = useSettingsPages();
  const pageOf = ({ open }: ReleaseItem): SettingsCategory | null => {
    const page = open?.replace(/^settings:/, '');
    return page && has(page) ? page : null;
  };
  const page = pageOf(items[shown]);
  useLayoutEffect(() => {
    if (!page && document.activeElement === go.current) notes.current?.focus();
  }, [page]);
  // The arrow that goes, at the first and the last item, hands the keyboard to the other one.
  // biome-ignore lint/correctness/useExhaustiveDependencies: the arrows come and go with the item shown.
  useLayoutEffect(() => {
    if (document.activeElement?.matches('.release-arrows > [aria-disabled="true"]')) {
      arrows.current?.querySelector<HTMLElement>('[aria-disabled="false"]')?.focus();
    }
  }, [shown]);

  const [stacked, setStacked] = useState(false);
  const fit = useStableEvent(() => {
    const width = strip.current?.clientWidth;
    if (!width) return;
    strip.current?.scrollTo({ left: shown * width, behavior: 'instant' });
    // The dots keep the middle: a shortcut too long for the room beside them takes the next line.
    if (go.current && dots.current) {
      setStacked(go.current.offsetWidth + 2 > (width - 24 - dots.current.offsetWidth) / 2);
    }
  });
  useLayoutEffect(() => {
    if (!strip.current) return undefined;
    fit();
    const observer = new ResizeObserver(fit);
    observer.observe(strip.current);
    return () => observer.disconnect();
  }, [fit]);

  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
    event.preventDefault();
    turn(event.key === 'ArrowLeft' ? -1 : 1);
  };
  return (
    <section
      className="release-banner"
      {...(several
        ? {
            role: 'group',
            'aria-label': t('What’s new in {{version}}', { version }),
            'data-no-edge-swipe': '',
            onKeyDown,
          }
        : { role: 'status' })}
    >
      <div
        ref={strip}
        className="release-pages"
        {...(several ? { tabIndex: -1, 'aria-live': 'polite' as const, ...stripProps } : {})}
      >
        {items.map((item, index) => (
          // biome-ignore lint/suspicious/noArrayIndexKey: a release's items never change their order.
          <div key={index} className="release-page" inert={index !== shown}>
            <ReleasePicture {...item} />
            <ReleaseCopy {...item} />
          </div>
        ))}
      </div>
      {several && (
        <div ref={arrows} className="release-arrows">
          <IconButton icon="triangle-left" label={t('Previous')} aria-disabled={shown === 0} onClick={() => turn(-1)} />
          <IconButton
            icon="triangle-right"
            label={t('Next')}
            aria-disabled={shown === items.length - 1}
            onClick={() => turn(1)}
          />
        </div>
      )}
      {(several || page) && (
        <div className={`release-banner-actions${stacked ? ' is-stacked' : ''}`}>
          {several && (
            <span ref={dots} className="release-dots" role="img" aria-label={`${shown + 1}/${items.length}`}>
              {items.map((_, index) => (
                // biome-ignore lint/suspicious/noArrayIndexKey: a dot is its place in the row.
                <i key={index} className={index === shown ? 'is-shown' : undefined} />
              ))}
            </span>
          )}
          {items.some(pageOf) && (
            // Its room stays when the item shown has no place to open: nothing beside it moves.
            <Button
              ref={go}
              variant="primary"
              style={page ? undefined : { visibility: 'hidden' }}
              onClick={() => page && onOpenPage(page)}
            >
              {t('Go there')}
            </Button>
          )}
        </div>
      )}
      <div className="release-banner-top">
        <Button ref={notes} variant="ghost" className="release-banner-notes" onClick={() => onNotes(shown)}>
          {t('View update notes')}
        </Button>
        <IconButton icon="close-small" className="release-banner-close" label={t('Close')} onClick={onClose} />
      </div>
    </section>
  );
}

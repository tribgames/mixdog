import { type KeyboardEvent, type PointerEvent, type RefObject, useLayoutEffect, useRef, useState } from 'react';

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
  return (
    <img className="release-picture" src={releasePictureUrl(picture)} alt={alt} loading="lazy" draggable={false} />
  );
}

export function ReleaseCopy({ title, text }: Pick<ReleaseItem, 'title' | 'text'>) {
  return (
    <div className="release-copy">
      <b>{title}</b>
      <p>{text}</p>
    </div>
  );
}

/** The strip of pages: the one a finger, a trackpad, the mouse or a dot leaves in sight is the page shown. */
function usePages(count: number, strip: RefObject<HTMLDivElement | null>) {
  const [shown, setShown] = useState(0);
  // The page a glide is on its way to: it counts as shown, so a second press goes on from there.
  const heading = useRef<number | null>(null);
  const drag = useRef<{ page: number; x: number; left: number } | null>(null);
  const arrive = () => {
    heading.current = null;
    delete strip.current?.dataset.dragged;
  };
  const goTo = (page: number) => {
    if (!strip.current || page < 0 || page >= count) return;
    const left = page * strip.current.clientWidth;
    if (strip.current.scrollLeft === left) arrive();
    else heading.current = page;
    setShown(page);
    strip.current.scrollTo({ left });
  };
  const onScroll = () => {
    if (!strip.current?.clientWidth) return;
    const at = strip.current.scrollLeft / strip.current.clientWidth;
    if (heading.current !== null && Math.abs(at - heading.current) < 0.01) arrive();
    if (heading.current === null) setShown(Math.round(at));
  };
  const onPointerDown = (event: PointerEvent) => {
    if (!strip.current) return;
    arrive();
    if (event.pointerType !== 'mouse' || event.button !== 0) return;
    strip.current.setPointerCapture(event.pointerId);
    drag.current = { page: shown, x: event.clientX, left: strip.current.scrollLeft };
  };
  const onPointerMove = (event: PointerEvent) => {
    if (!drag.current || !strip.current) return;
    strip.current.dataset.dragged = '';
    strip.current.scrollTo({ left: drag.current.left + drag.current.x - event.clientX, behavior: 'instant' });
  };
  const letGo = () => {
    if (!drag.current || !strip.current) return;
    const { page, left } = drag.current;
    drag.current = null;
    const moved = strip.current.scrollLeft - left;
    goTo(Math.abs(moved) > strip.current.clientWidth / 5 ? page + Math.sign(moved) : page);
  };
  return {
    shown,
    goTo,
    stripProps: {
      onScroll,
      onWheel: arrive,
      onTouchStart: arrive,
      onPointerDown,
      onPointerMove,
      onLostPointerCapture: letGo,
    },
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
    : [
        {
          title: t('New version v{{version}}', { version: version.slice(1) }),
          text: t('See what changed in this version.'),
        },
      ];
  const several = items.length > 1;
  const strip = useRef<HTMLDivElement>(null);
  const dots = useRef<HTMLDivElement>(null);
  const go = useRef<HTMLButtonElement>(null);
  const notes = useRef<HTMLButtonElement>(null);
  const { shown, goTo, stripProps } = usePages(items.length, strip);
  const { has } = useSettingsPages();
  const pageOf = ({ open }: ReleaseItem): SettingsCategory | null => {
    const page = open?.replace(/^settings:/, '');
    return page && has(page) ? page : null;
  };
  const page = pageOf(items[shown]);
  useLayoutEffect(() => {
    if (!page && document.activeElement === go.current) notes.current?.focus();
  }, [page]);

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
    goTo(shown + (event.key === 'ArrowLeft' ? -1 : 1));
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
      {(several || page) && (
        <div className={`release-banner-actions${stacked ? ' is-stacked' : ''}`}>
          {several && (
            <div ref={dots} className="release-dots">
              {items.map((item, index) => (
                <button
                  // biome-ignore lint/suspicious/noArrayIndexKey: a dot is its place in the row.
                  key={index}
                  type="button"
                  aria-label={item.title}
                  aria-current={index === shown || undefined}
                  onClick={() => goTo(index)}
                />
              ))}
            </div>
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

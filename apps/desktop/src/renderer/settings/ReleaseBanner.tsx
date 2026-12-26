import { type KeyboardEvent, useEffect, useLayoutEffect, useRef, useState } from 'react';

import { appVersion, releasePictureUrl } from '../app-meta';
import { t } from '../i18n';
import { Button, IconButton } from '../ui/primitives';
import { type ChangelogRelease, DEFAULT_PICTURE, type ReleaseItem, selectWhatsNew } from './changelog';
import { loadReleases } from './changelog-source';
import { scrollPanelList, turnPages } from './release-pages';
import type { SettingsCategory } from './settings-items';
import { useSettingsPages } from './use-settings-pages';
import './release-banner.css';

/** The running version's section in the UI language. */
export async function prepareReleaseBanner(): Promise<ChangelogRelease | undefined> {
  return selectWhatsNew(await loadReleases(), appVersion());
}

/** An item's picture; the common one where it has none, or one that does not load. */
export function ReleasePicture({ picture = DEFAULT_PICTURE, alt = '' }: Pick<ReleaseItem, 'picture' | 'alt'>) {
  const [broken, setBroken] = useState(false);
  const own = broken ? undefined : releasePictureUrl(picture);
  return (
    <img
      className="release-picture"
      src={own ?? releasePictureUrl(DEFAULT_PICTURE)}
      alt={own ? alt : ''}
      draggable={false}
      onError={() => setBroken(true)}
    />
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
  const banner = useRef<HTMLElement>(null);
  const strip = useRef<HTMLDivElement>(null);
  const actions = useRef<HTMLDivElement>(null);
  const dots = useRef<HTMLDivElement>(null);
  const go = useRef<HTMLButtonElement>(null);
  const notes = useRef<HTMLButtonElement>(null);
  const pages = useRef<ReturnType<typeof turnPages>>(null);
  const [shown, setShown] = useState(0);
  useEffect(() => {
    if (!banner.current || !strip.current || items.length < 2) return undefined;
    const turning = turnPages(banner.current, strip.current, items.length, setShown);
    pages.current = turning;
    return turning.stop;
  }, [items.length]);
  useEffect(() => (banner.current ? scrollPanelList(banner.current) : undefined), []);

  const { has } = useSettingsPages();
  const pageOf = ({ open }: ReleaseItem): SettingsCategory | null => {
    const page = open?.replace(/^settings:/, '');
    return page && has(page) ? page : null;
  };
  const page = pageOf(items[shown]);
  // The keyboard stands on nothing that went out of sight.
  useLayoutEffect(() => {
    if (!page && document.activeElement === go.current) notes.current?.focus();
  }, [page]);
  useLayoutEffect(() => {
    if (dots.current?.contains(document.activeElement)) (dots.current.children[shown] as HTMLElement).focus();
  }, [shown]);

  // The dots keep the middle while the shortcut's name leaves them the room.
  const [aside, setAside] = useState(false);
  useLayoutEffect(() => {
    if (!banner.current) return undefined;
    const observer = new ResizeObserver(() => {
      if (!actions.current || !dots.current || !go.current) return;
      setAside(go.current.offsetWidth + 8 > (actions.current.clientWidth - dots.current.offsetWidth) / 2);
    });
    observer.observe(banner.current);
    return () => observer.disconnect();
  }, []);

  /** The dots' buttons overlap: a press goes to the dot nearest to it. */
  const nearest = (x: number) => {
    const away = [...(dots.current?.children ?? [])].map((dot) => {
      const { left, width } = dot.getBoundingClientRect();
      return Math.abs(x - left - width / 2);
    });
    return away.indexOf(Math.min(...away));
  };
  const [near, setNear] = useState(-1);
  const onDotKey = (event: KeyboardEvent) => {
    if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
    event.preventDefault();
    pages.current?.turn(shown + (event.key === 'ArrowLeft' ? -1 : 1));
  };
  return (
    <section
      ref={banner}
      className="release-banner"
      {...(several
        ? { role: 'group', 'aria-label': t('What’s new in {{version}}', { version }), 'data-no-edge-swipe': '' }
        : { role: 'status' })}
    >
      <div className="release-pages" aria-live={several ? 'polite' : undefined}>
        <div ref={strip} className="release-strip">
          {items.map((item, index) => (
            // biome-ignore lint/suspicious/noArrayIndexKey: a release's items never change their order.
            <div key={index} className="release-page" inert={index !== shown}>
              <ReleasePicture {...item} />
              <ReleaseCopy {...item} />
            </div>
          ))}
        </div>
      </div>
      {(several || page) && (
        <div ref={actions} className={`release-banner-actions${aside ? ' is-aside' : ''}`}>
          {several && (
            <div ref={dots} className="release-dots">
              {items.map((item, index) => (
                <button
                  // biome-ignore lint/suspicious/noArrayIndexKey: a dot is its place in the row.
                  key={index}
                  type="button"
                  className={index === near ? 'is-near' : undefined}
                  aria-label={`${index + 1}/${items.length} ${item.title}`}
                  aria-current={index === shown || undefined}
                  tabIndex={index === shown ? 0 : -1}
                  onClick={({ detail, clientX }) => pages.current?.turn(detail ? nearest(clientX) : index)}
                  onKeyDown={onDotKey}
                  onPointerMove={({ pointerType, clientX }) => pointerType === 'mouse' && setNear(nearest(clientX))}
                  onPointerLeave={() => setNear(-1)}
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
        <Button ref={notes} variant="quiet" size="sm" className="release-banner-notes" onClick={() => onNotes(shown)}>
          {t('View update notes')}
        </Button>
        <IconButton
          icon="close-small"
          size="sm"
          className="release-banner-close"
          label={t('Close')}
          onClick={onClose}
        />
      </div>
    </section>
  );
}

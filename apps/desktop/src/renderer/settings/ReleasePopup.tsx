import { type KeyboardEvent, useEffect, useLayoutEffect, useRef, useState } from 'react';

import { releasePictureUrl } from '../app-meta';
import { t } from '../i18n';
import { Dialog } from '../ui/dialog';
import { Button } from '../ui/primitives';
import { type ChangelogRelease, DEFAULT_PICTURE, type ReleaseItem } from './changelog';
import { ReleaseNotesButton, releaseNumber } from './release-notes-button';
import { turnPages } from './release-pages';
import { drawnPicture, ReleaseScene } from './release-scenes';
import './release-popup.css';

/** An item's picture: drawn by the app, or a file; the common one where it has none, or one that does not load. */
function ReleasePicture({ picture = DEFAULT_PICTURE, alt = '' }: Pick<ReleaseItem, 'picture' | 'alt'>) {
  const [broken, setBroken] = useState(false);
  const drawn = drawnPicture(picture);
  if (drawn) {
    return (
      <div className="release-picture" role="img" aria-label={alt}>
        <ReleaseScene name={drawn} />
      </div>
    );
  }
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

/** What the running version brings, in the middle of the window once after an update (useReleaseNews). */
export function ReleasePopup({
  release,
  leaving,
  placeOf,
  onNotes,
  onFollow,
  onClose,
  onGone,
}: {
  release: ChangelogRelease;
  /** It fades from over the window, until `onGone`. */
  leaving: boolean;
  /** The way to an item's `open` from here; null where this device has no such place. */
  placeOf(open: string | undefined): (() => void) | null;
  onNotes(): void;
  /** Leaves by the way of the item shown. */
  onFollow(go: () => void): void;
  onClose(): void;
  onGone(): void;
}) {
  const { items } = release;
  const strip = useRef<HTMLDivElement>(null);
  const dots = useRef<HTMLDivElement>(null);
  const go = useRef<HTMLButtonElement>(null);
  const pages = useRef<ReturnType<typeof turnPages>>(null);
  const [shown, setShown] = useState(0);
  /** The page a turn led to, read out: nothing before the first. */
  const [told, setTold] = useState<number | null>(null);
  /** The pages whose picture has played its act: the one shown, and the one still gliding out of sight. */
  const [played, setPlayed] = useState<readonly number[]>([0]);
  useEffect(() => {
    const card = strip.current?.closest<HTMLElement>('[role="dialog"]');
    if (!card || !strip.current || items.length < 2) return undefined;
    let at = 0;
    const turning = turnPages(card, strip.current, items.length, (page) => {
      setPlayed([at, page]);
      setShown(page);
      setTold(page);
      at = page;
    });
    pages.current = turning;
    const onKey = ({ key }: globalThis.KeyboardEvent) => {
      if (key === 'ArrowLeft' || key === 'ArrowRight') turning.turn(at + (key === 'ArrowLeft' ? -1 : 1));
    };
    // A press on the picture goes on, from the last to the first.
    const onPress = ({ target }: MouseEvent) => {
      if ((target as Element).closest('.release-picture')) turning.turn((at + 1) % items.length);
    };
    card.addEventListener('keydown', onKey);
    card.addEventListener('click', onPress);
    return () => {
      turning.stop();
      card.removeEventListener('keydown', onKey);
      card.removeEventListener('click', onPress);
    };
  }, [items.length]);

  const way = placeOf(items[shown].open);
  const reachable = way !== null;
  // The keyboard stands on nothing that went out of sight.
  useLayoutEffect(() => {
    if (!reachable && document.activeElement === go.current)
      go.current?.closest<HTMLElement>('[role="dialog"]')?.focus();
  }, [reachable]);
  useLayoutEffect(() => {
    if (dots.current?.contains(document.activeElement)) (dots.current.children[shown] as HTMLElement).focus();
  }, [shown]);
  const onDotKey = (event: KeyboardEvent) => {
    if (event.key === 'ArrowLeft' || event.key === 'ArrowRight') event.preventDefault();
  };
  return (
    <Dialog
      size="small"
      poster
      leaving={leaving}
      onGone={onGone}
      title={t('Update {{version}}', { version: releaseNumber(release) })}
      badge={<ReleaseNotesButton release={release} onClick={onNotes} />}
      onClose={onClose}
    >
      <div className="release-news">
        <p className="sr-only" aria-live="polite">
          {told !== null && `${told + 1}/${items.length} ${items[told].title}. ${items[told].text}`}
        </p>
        <div className="release-pages">
          <div
            ref={strip}
            className="release-strip"
            onTransitionEnd={({ target }) => target === strip.current && setPlayed([shown])}
          >
            {items.map((item, index) => (
              <div
                // biome-ignore lint/suspicious/noArrayIndexKey: a release's items never change their order.
                key={index}
                className="release-page"
                inert={index !== shown}
                data-play={played.includes(index) ? '' : undefined}
              >
                <ReleasePicture {...item} />
                <div className="release-copy">
                  <h3>{item.title}</h3>
                  <p>{item.text}</p>
                </div>
              </div>
            ))}
          </div>
        </div>
        <div className="release-foot">
          {items.some((item) => placeOf(item.open)) && (
            // Its room stays when the item shown has no place to open: nothing beside it moves.
            <Button
              ref={go}
              variant="primary"
              style={reachable ? undefined : { visibility: 'hidden' }}
              onClick={() => way && onFollow(way)}
            >
              {t('Go there')}
            </Button>
          )}
          {items.length > 1 && (
            <div ref={dots} className="release-dots">
              {items.map((item, index) => (
                <button
                  // biome-ignore lint/suspicious/noArrayIndexKey: a dot is its place in the row.
                  key={index}
                  type="button"
                  aria-label={`${index + 1}/${items.length} ${item.title}`}
                  aria-current={index === shown || undefined}
                  tabIndex={index === shown ? 0 : -1}
                  onClick={() => pages.current?.turn(index)}
                  onKeyDown={onDotKey}
                />
              ))}
            </div>
          )}
        </div>
      </div>
    </Dialog>
  );
}

import { type CSSProperties, type RefObject, useLayoutEffect, useRef, useState } from 'react';
import { registerIdleReclaim } from './idle-reclaim';
import { onSessionPreviewsDeleted, previewKey } from './image-preview-store';
import { subscribeMediaSession } from './remote-file-preview';

const PICTURE_BOX_LIMIT = 512;
/** What each line last showed: its picture's box, or no picture (`box` null). */
const pictureBoxes = new Map<string, { session: string; box: { width: number; height: number } | null }>();

onSessionPreviewsDeleted((session) => {
  for (const [key, held] of pictureBoxes) if (held.session === session) pictureBoxes.delete(key);
});
registerIdleReclaim(() => pictureBoxes.clear());
subscribeMediaSession(() => pictureBoxes.clear());

function rememberPictureBox(key: string, session: string, picture: HTMLImageElement | null): void {
  const box = picture && { width: picture.offsetWidth, height: picture.offsetHeight };
  // A hidden pane lays nothing out.
  if (box && (box.width <= 0 || box.height <= 0)) return;
  pictureBoxes.delete(key);
  pictureBoxes.set(key, { session, box });
  while (pictureBoxes.size > PICTURE_BOX_LIMIT) pictureBoxes.delete(pictureBoxes.keys().next().value as string);
}

export interface PictureHold {
  /** The held box, for whatever stands where the picture goes; undefined while nothing is held. */
  style: CSSProperties | undefined;
  /** The lookup has yet to answer, and the last one found no picture. */
  missing: boolean;
  /** The `<img>` showing `shown`. */
  ref: RefObject<HTMLImageElement | null>;
  /** That `<img>`'s load handler. */
  onLoad(): void;
}

/** A local image's box across its mounts, by conversation (`session`, '' for none) and `line` (the view and file).
 *  Mounted again (its row scrolled back into view, its conversation or document shown again), the image holds the box
 *  of what it last showed until that has loaded again, so the row keeps its height instead of shrinking to the
 *  loading box and growing back. The box is what the last settled lookup showed: a picture's own box once it loaded
 *  (a kept copy's included), none (`missing`) when it found no picture. A box, never a URL: a preview URL dies with
 *  its owner's token or blob.
 *  `settled`: the lookup has answered. `shown`: the picture shown, '' for none. */
export function usePictureHold(session: string, line: string, settled: boolean, shown: string): PictureHold {
  const key = previewKey(session, line);
  const [loaded, setLoaded] = useState('');
  const ref = useRef<HTMLImageElement>(null);
  useLayoutEffect(() => {
    if (!settled) return;
    if (!shown) rememberPictureBox(key, session, null);
    else if (loaded === shown && ref.current) rememberPictureBox(key, session, ref.current);
  }, [key, session, settled, shown, loaded]);
  const held = pictureBoxes.get(key);
  const box = held?.box;
  return {
    missing: !settled && held?.box === null,
    style: box && (!settled || loaded !== shown) ? { width: box.width, height: box.height } : undefined,
    ref,
    onLoad: () => setLoaded(shown),
  };
}

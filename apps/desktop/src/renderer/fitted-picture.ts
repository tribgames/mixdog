import { useEffect, useRef, useState } from 'react';
import { onceConnected } from './remote-connection-state';

// Pictures of the PC as this screen fits them (remote-file-preview.ts): shown under their own blob: URLs, each with the way to its
// original, which crosses only once the picture is drawn larger than the copy is, or saved.

/** The original of a picture shown fitted: its drawn size, how wide the shown copy is, and its bytes. */
export interface PictureOriginal {
  width: number;
  height: number;
  fitted: number;
  read(signal?: AbortSignal): Promise<Blob>;
}

const originals = new Map<string, PictureOriginal>();

export function registerFittedPicture(url: string, original: PictureOriginal): void {
  originals.set(url, original);
}

/** `url` was revoked. */
export const dropFittedPicture = (url: string): void => void originals.delete(url);

export const pictureOriginal = (url: string): PictureOriginal | undefined => originals.get(url);

/** The size `image` has on the PC, whatever copy of it is shown; 0 before it is known. */
export function naturalSize(image: HTMLImageElement): { width: number; height: number } {
  if (!image.naturalWidth) return { width: 0, height: 0 };
  const { width, height } = originals.get(image.src) ?? { width: image.naturalWidth, height: image.naturalHeight };
  return { width, height };
}

/** The pixels of this screen, as a picture filling it needs them. */
export function screenBox(): { width: number; height: number } {
  const ratio = window.devicePixelRatio || 1;
  return { width: Math.round(window.innerWidth * ratio), height: Math.round(window.innerHeight * ratio) };
}

/** How wide (px) `original`'s copy is good for: one that has all its pixels is drawn larger than they are wherever it is small. */
const goodFor = ({ width, fitted }: PictureOriginal): number =>
  fitted < width ? fitted : Math.max(fitted, screenBox().width);

/** `src`, or its original's URL once `drawnWidth` (CSS px) asked for more pixels than the shown copy has. */
export function useFullPicture(src: string, drawnWidth: number): string {
  const [asked, setAsked] = useState('');
  const [full, setFull] = useState({ src: '', url: '' });
  // Where a read of the original failed: it is asked again once the picture is drawn at another width.
  const [failed, setFailed] = useState({ src: '', drawnWidth: 0 });
  const drawn = useRef(drawnWidth);
  drawn.current = drawnWidth;
  const original = originals.get(src);
  const small = original && drawnWidth * (window.devicePixelRatio || 1) > goodFor(original) * 1.05;
  if (small && asked !== src && !(failed.src === src && failed.drawnWidth === drawnWidth)) setAsked(src);
  useEffect(() => {
    const wanted = asked ? originals.get(asked) : undefined;
    if (!wanted) return undefined;
    const stop = new AbortController();
    let url = '';
    onceConnected(() => wanted.read(stop.signal), stop.signal).then(
      (picture) => {
        if (stop.signal.aborted) return;
        url = URL.createObjectURL(picture);
        originals.set(url, { ...wanted, fitted: wanted.width, read: async () => picture });
        setFull({ src: asked, url });
      },
      // The copy stays.
      () => {
        if (stop.signal.aborted) return;
        setFailed({ src: asked, drawnWidth: drawn.current });
        setAsked('');
      }
    );
    return () => {
      stop.abort();
      if (!url) return;
      originals.delete(url);
      URL.revokeObjectURL(url);
    };
  }, [asked]);
  return full.src === src && asked === src ? full.url : src;
}

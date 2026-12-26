import { AudioLines, Image as ImageIcon, Play } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';

import { ProgressSpinner } from './ProgressSpinner';
import type { MediaKind } from './studio-support';

const THUMB_STALL_MS = 120;
/** Screen pixels one stored pixel may cover before a tile asks for a larger picture. */
const SOFT_SCALE = 1.5;

/** The larger picture of a tile drawn well over its thumbnail's own size, read once the tile is in sight. */
function useSharpPicture(shown: HTMLImageElement | null, width: number, read?: () => Promise<string>): string {
  const [sharp, setSharp] = useState('');
  const readRef = useRef(read);
  readRef.current = read;
  const soft = Boolean(
    read && shown?.naturalWidth && width * window.devicePixelRatio > shown.naturalWidth * SOFT_SCALE
  );
  useEffect(() => {
    if (!soft || !shown || sharp) return undefined;
    let stopped = false;
    let reading = false;
    const observer = new IntersectionObserver((entries) => {
      if (reading || !entries.some((entry) => entry.isIntersecting)) return;
      reading = true;
      void readRef
        .current?.()
        // A failed read leaves the thumbnail; the tile asks again the next time it comes into sight.
        .catch(() => '')
        .then((url) => {
          reading = false;
          if (stopped) URL.revokeObjectURL(url);
          else setSharp(url);
        });
    });
    observer.observe(shown);
    return () => {
      stopped = true;
      observer.disconnect();
    };
  }, [soft, shown, sharp]);
  useEffect(() => () => URL.revokeObjectURL(sharp), [sharp]);
  return sharp;
}

export function StudioThumbnail({
  src,
  kind,
  eager,
  pending = false,
  width = 0,
  readSharp,
  onLoad,
  onError,
  onStall,
}: {
  src: string;
  kind: MediaKind;
  eager: boolean;
  pending?: boolean;
  /** The width the tile is drawn at. */
  width?: number;
  /** The address of the same picture in a larger size, where a tile may outgrow its thumbnail. */
  readSharp?: () => Promise<string>;
  onLoad: () => void;
  onError?: () => void;
  onStall?: () => void;
}) {
  const [loadedSource, setLoadedSource] = useState('');
  const [failedSource, setFailedSource] = useState('');
  const [sharpReady, setSharpReady] = useState('');
  const [image, setImage] = useState<HTMLImageElement | null>(null);
  const settledRef = useRef(false);
  const onStallRef = useRef(onStall);
  onStallRef.current = onStall;
  useEffect(() => {
    settledRef.current = false;
    // The gallery withdraws a source that failed; the same address handed back is a new try.
    if (!src) setFailedSource('');
    if (!src || !onStallRef.current) return undefined;
    const timer = window.setTimeout(() => {
      if (!settledRef.current) onStallRef.current?.();
    }, THUMB_STALL_MS);
    return () => window.clearTimeout(timer);
  }, [src]);
  const ready = Boolean(src && loadedSource === src);
  const failed = Boolean(src && failedSource === src);
  const sharp = useSharpPicture(ready ? image : null, width, readSharp);
  if (!src && pending) {
    return (
      <span className="studio-thumbnail-loading" aria-hidden="true">
        <ProgressSpinner size={18} className="studio-spinner" />
      </span>
    );
  }
  if (!src || failed) {
    let glyph = <ImageIcon size={24} aria-hidden="true" />;
    if (kind === 'video') glyph = <Play size={24} aria-hidden="true" />;
    if (kind === 'audio') glyph = <AudioLines size={24} aria-hidden="true" />;
    return <span className="studio-tile-glyph">{glyph}</span>;
  }
  return (
    <>
      {!ready && (
        <span className="studio-thumbnail-loading" aria-hidden="true">
          <ProgressSpinner size={18} className="studio-spinner" />
        </span>
      )}
      <img
        ref={setImage}
        src={src}
        alt=""
        className="studio-thumbnail-image"
        data-ready={ready ? 'true' : 'false'}
        loading={eager ? 'eager' : 'lazy'}
        fetchPriority={eager ? 'high' : 'auto'}
        onError={() => {
          settledRef.current = true;
          setFailedSource(src);
          onError?.();
        }}
        onLoad={() => {
          settledRef.current = true;
          setFailedSource((current) => (current === src ? '' : current));
          setLoadedSource(src);
          onLoad();
        }}
      />
      {sharp ? (
        <img
          src={sharp}
          alt=""
          className="studio-thumbnail-image studio-thumbnail-sharp"
          data-ready={sharpReady === sharp ? 'true' : 'false'}
          onLoad={() => setSharpReady(sharp)}
        />
      ) : null}
    </>
  );
}

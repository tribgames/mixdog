import { AudioLines, Image as ImageIcon, Play } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';

import { ProgressSpinner } from './ProgressSpinner';
import type { MediaKind } from './studio-support';

const THUMB_STALL_MS = 120;

export function StudioThumbnail({
  src,
  kind,
  eager,
  pending = false,
  onLoad,
  onError,
  onStall,
}: {
  src: string;
  kind: MediaKind;
  eager: boolean;
  pending?: boolean;
  onLoad: () => void;
  onError?: () => void;
  onStall?: () => void;
}) {
  const [loadedSource, setLoadedSource] = useState('');
  const [failedSource, setFailedSource] = useState('');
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
    </>
  );
}

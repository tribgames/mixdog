import { AudioLines, Film, ImageIcon } from 'lucide-react';
import { useState } from 'react';
import type { StudioInput } from './studio-support';

export function StudioInputIcon({ input, size = 16 }: { input: StudioInput; size?: number }) {
  if (input === 'video') return <Film size={size} aria-hidden="true" />;
  if (input === 'audio') return <AudioLines size={size} aria-hidden="true" />;
  return <ImageIcon size={size} aria-hidden="true" />;
}

/** A file's picture, or the icon of its kind while there is none to show. */
export function StudioPicture({ src, input, lazy }: { src?: string; input: StudioInput; lazy?: boolean }) {
  const [failed, setFailed] = useState('');
  // The gallery withdraws a source that failed; the same address handed back is a new try.
  if (!src && failed) setFailed('');
  if (!src || src === failed) return <StudioInputIcon input={input} />;
  return <img src={src} alt="" loading={lazy ? 'lazy' : undefined} draggable={false} onError={() => setFailed(src)} />;
}

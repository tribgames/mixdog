import { AudioLines, Film, ImageIcon } from 'lucide-react';
import type { StudioInput } from './studio-support';

export function StudioInputIcon({ input, size = 16 }: { input: StudioInput; size?: number }) {
  if (input === 'video') return <Film size={size} aria-hidden="true" />;
  if (input === 'audio') return <AudioLines size={size} aria-hidden="true" />;
  return <ImageIcon size={size} aria-hidden="true" />;
}

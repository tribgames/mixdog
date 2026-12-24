import { FileText } from 'lucide-react';
import type { CSSProperties } from 'react';
import { setiIconFor } from './seti-icons';

// Seti has no Hangul glyph, and its Word glyph is a W.
const HANGUL_DOCUMENT = /\.hwpx?$/i;

/** Seti file glyph (file icon theme; folders stay icon-less). Shared by the
 *  explorer, dock rows and chat file links so a file looks the same everywhere. */
export function SetiFileIcon({ name, className = '' }: { name: string; className?: string }) {
  if (HANGUL_DOCUMENT.test(name)) {
    return (
      <span
        className={className ? `seti-icon link-glyph ${className}` : 'seti-icon link-glyph'}
        data-icon-kind="hangul"
        style={{ '--seti-color': '#519aba' } as CSSProperties}
        aria-hidden="true"
      >
        <FileText size="1em" aria-hidden="true" />
      </span>
    );
  }
  const icon = setiIconFor(name);
  // The colour goes out as a custom property, never as an inline `color`: the
  // table is Seti's dark set, and desktop.css retunes it on light surfaces.
  // An inline color would win that cascade and keep 1.7:1 glyphs on paper.
  return (
    <span
      className={className ? `seti-icon ${className}` : 'seti-icon'}
      style={icon.color ? ({ '--seti-color': icon.color } as CSSProperties) : undefined}
      aria-hidden="true"
    >
      {icon.glyph}
    </span>
  );
}

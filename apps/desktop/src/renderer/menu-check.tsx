import { Check } from 'lucide-react';
import type { CSSProperties } from 'react';

/** The mark of a menu row's choice, at the row's right end: after its label and
 *  right-hand text, before a submenu arrow. An unmarked row keeps the room, so
 *  the right-hand texts line up. */
export function MenuCheck({ checked = false, size = 14 }: { checked?: boolean; size?: number }) {
  return (
    <span className="mx-menu-check" style={{ '--mx-menu-check-size': `${size}px` } as CSSProperties} aria-hidden="true">
      {checked && <Check size={size} strokeWidth={size >= 16 ? 1.75 : undefined} />}
    </span>
  );
}

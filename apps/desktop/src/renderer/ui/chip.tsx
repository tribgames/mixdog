import { X } from 'lucide-react';
import type { ReactNode } from 'react';
import { classes } from './classes';
import './chip.css';

/** A word on the state of something. */
export function Chip({
  tone,
  dot = false,
  children,
}: {
  tone?: 'ok' | 'warn' | 'bad' | 'key';
  dot?: boolean;
  children: ReactNode;
}) {
  return (
    <span className="mx-chip" data-tone={tone}>
      {dot && <i aria-hidden="true" />}
      {children}
    </span>
  );
}

/** A chip to press: a filter that is on or off (`pressed`), or something listed that a press takes away (`onRemove`). */
export function ChipButton({
  children,
  disabled,
  ...does
}: { children: ReactNode; disabled?: boolean } & (
  | { pressed: boolean; onChange(pressed: boolean): void }
  | { onRemove(): void; removeLabel: string }
)) {
  const removes = 'onRemove' in does;
  return (
    <button
      type="button"
      className={classes('mx-chip-button', removes && 'is-held')}
      aria-pressed={removes ? undefined : does.pressed}
      aria-label={removes ? does.removeLabel : undefined}
      disabled={disabled}
      onClick={() => (removes ? does.onRemove() : does.onChange(!does.pressed))}
    >
      {children}
      {removes && <X size={14} aria-hidden="true" />}
    </button>
  );
}

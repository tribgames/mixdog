import { ArrowLeft, X } from 'lucide-react';
import {
  type ButtonHTMLAttributes,
  type HTMLAttributes,
  type ReactNode,
  type Ref,
  useLayoutEffect,
  useRef,
} from 'react';

import { coverConversation } from '../conversation-cover';
import { t } from '../i18n';
import { usePhoneSurfaceMarked } from '../mobile-surface';
import { MxIcon } from '../MxIcon';
import { classes } from './classes';
import type { ControlSize } from './field';

const drawn = (icon: ReactNode) => (typeof icon === 'string' ? <MxIcon name={icon} size={14} /> : icon);

/** A press that says what it does. One `primary` (or `danger`) to a place; `secondary` for the rest; `quiet` beside
 *  them (Cancel, Delete with `quiet-danger`). */
export function Button({
  variant = 'secondary',
  size = 'md',
  icon,
  busy = false,
  className,
  children,
  disabled,
  ...props
}: ButtonHTMLAttributes<HTMLButtonElement> & {
  variant?: 'primary' | 'secondary' | 'quiet' | 'danger' | 'quiet-danger';
  size?: ControlSize;
  /** The name of an `MxIcon`, or an icon of 14 px. */
  icon?: ReactNode;
  /** Its work runs: it turns and takes no press. */
  busy?: boolean;
  /** Only for a face of the screen's own (a toast's action): with a class the screen's rules reach it, without one none. */
  className?: string;
  ref?: Ref<HTMLButtonElement>;
}) {
  return (
    <button
      {...props}
      type={props.type || 'button'}
      className={classes('mx-button', !className && 'is-set', `is-${variant}`, `is-${size}`, className)}
      disabled={disabled || busy}
      aria-busy={busy || undefined}
    >
      {busy ? <MxIcon name="loading" size={14} /> : drawn(icon)}
      {children}
    </button>
  );
}

/** A press whose sign says enough; `label` is its name and its tooltip. */
export function IconButton({
  icon,
  label,
  size = 'md',
  pressed,
  className,
  ...props
}: Omit<ButtonHTMLAttributes<HTMLButtonElement>, 'aria-label' | 'aria-pressed'> & {
  /** The name of an `MxIcon`, or an icon of 16 px. */
  icon: ReactNode;
  label: string;
  /** `xs` closes a strip or a toast. */
  size?: ControlSize | 'xs';
  /** For one that stays down (a pin, a filter). */
  pressed?: boolean;
  /** As `Button`'s. */
  className?: string;
  ref?: Ref<HTMLButtonElement>;
}) {
  return (
    <button
      data-tooltip={label}
      {...props}
      type={props.type || 'button'}
      className={classes('mx-icon-button', !className && 'is-set', `is-${size}`, className)}
      aria-label={label}
      aria-pressed={pressed}
    >
      {typeof icon === 'string' ? <MxIcon name={icon} size={16} /> : icon}
    </button>
  );
}

export function Toolbar({ className, ...props }: HTMLAttributes<HTMLDivElement>) {
  return <div {...props} className={classes('mx-toolbar', className)} />;
}

export function MenuList({ label, children, className }: { label: string; children: ReactNode; className?: string }) {
  return (
    <div role="menu" aria-label={label} className={classes('mx-menu', className)}>
      {children}
    </div>
  );
}

/** The layer whose dialog fills a phone screen behind this back arrow (07-mobile-chrome.css); null for any other arrow. */
function filledLayer(arrow: Element | null): HTMLElement | null {
  const dialog = arrow?.closest('header')?.parentElement;
  const layer = dialog?.getAttribute('role') === 'dialog' ? dialog.parentElement : null;
  return layer?.matches('.schedules-dialog-layer, .settings-confirm-layer, .settings-oauth-layer') ? layer : null;
}

function DialogBackArrow() {
  const arrow = useRef<SVGSVGElement>(null);
  const phone = usePhoneSurfaceMarked();
  useLayoutEffect(() => (phone ? coverConversation(filledLayer(arrow.current)) : undefined), [phone]);
  return <ArrowLeft ref={arrow} aria-hidden="true" size={16} className="dialog-close-back" />;
}

/** A dialog close control's glyphs: the X on a card, and the back arrow that
 *  replaces it while the dialog fills a phone screen (07-mobile-chrome.css). */
export function DialogCloseGlyphs() {
  return (
    <>
      <X aria-hidden="true" size={16} className="dialog-close-x" />
      <DialogBackArrow />
    </>
  );
}

/** The back arrow heading a dialog that fills a phone screen, for a dialog
 *  whose card has no close control of its own. */
export function DialogBackButton({ onClick, disabled }: { onClick(): void; disabled?: boolean }) {
  const phone = usePhoneSurfaceMarked();
  if (!phone) return null;
  return (
    <button type="button" className="dialog-back-button" aria-label={t('Close')} disabled={disabled} onClick={onClick}>
      <DialogBackArrow />
    </button>
  );
}

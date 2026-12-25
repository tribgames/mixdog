import { ArrowLeft, X } from 'lucide-react';
import {
  forwardRef,
  useEffect,
  useLayoutEffect,
  useRef,
  type ButtonHTMLAttributes,
  type HTMLAttributes,
  type InputHTMLAttributes,
  type ReactNode,
  type Ref,
  type SelectHTMLAttributes,
} from 'react';

import { coverConversation } from '../conversation-cover';
import { t } from '../i18n';
import { useMobileBack } from '../mobile-back';
import { usePhoneSurfaceMarked } from '../mobile-surface';
import { MxIcon } from '../MxIcon';
import { acquireTitleBarDim } from '../titlebar-dim';

function classes(...values: Array<string | false | null | undefined>): string {
  return values.filter(Boolean).join(' ');
}

export function Button({
  variant = 'secondary',
  size = 'sm',
  icon,
  busy = false,
  className,
  children,
  disabled,
  ...props
}: ButtonHTMLAttributes<HTMLButtonElement> & {
  variant?: 'primary' | 'secondary' | 'ghost' | 'danger';
  size?: 'xs' | 'sm' | 'md';
  icon?: string;
  busy?: boolean;
  ref?: Ref<HTMLButtonElement>;
}) {
  return (
    <button
      {...props}
      type={props.type || 'button'}
      className={classes('mx-button', `is-${variant}`, `is-${size}`, className)}
      disabled={disabled || busy}
      aria-busy={busy || undefined}
    >
      {icon && <MxIcon name={busy ? 'loading' : icon} size={14} />}
      {children}
    </button>
  );
}

export function IconButton({
  icon,
  label,
  size = 'md',
  className,
  ...props
}: ButtonHTMLAttributes<HTMLButtonElement> & {
  icon: string;
  label: string;
  size?: 'sm' | 'md';
}) {
  return (
    <button
      data-tooltip={label}
      {...props}
      type={props.type || 'button'}
      className={classes('mx-icon-button', size === 'sm' && 'is-sm', className)}
      aria-label={label}
    >
      <MxIcon name={icon} size={16} />
    </button>
  );
}

export const TextInput = forwardRef<HTMLInputElement, InputHTMLAttributes<HTMLInputElement>>(function TextInput(
  { className, ...props },
  ref
) {
  return <input {...props} ref={ref} className={classes('mx-input', className)} />;
});

export function Select({ className, children, ...props }: SelectHTMLAttributes<HTMLSelectElement>) {
  return (
    <select {...props} className={classes('mx-select', className)}>
      {children}
    </select>
  );
}

export function Toolbar({ className, ...props }: HTMLAttributes<HTMLDivElement>) {
  return <div {...props} className={classes('mx-toolbar', className)} />;
}

export function Tabs<T extends string>({
  items,
  value,
  onChange,
  className,
  tabClassName,
  listRef,
}: {
  items: ReadonlyArray<{ id: T; label: ReactNode; badge?: ReactNode }>;
  value: T;
  onChange(value: T): void;
  className?: string;
  tabClassName?: string;
  listRef?: Ref<HTMLDivElement>;
}) {
  return (
    <div ref={listRef} className={classes('mx-tabs', className)} role="tablist">
      {items.map((item) => (
        <button
          key={item.id}
          type="button"
          role="tab"
          aria-selected={item.id === value}
          className={classes('mx-tab', tabClassName, item.id === value && 'is-active')}
          onClick={() => onChange(item.id)}
        >
          {item.label}
          {item.badge}
        </button>
      ))}
    </div>
  );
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

export function DialogFrame({
  title,
  onClose,
  children,
  footer,
}: {
  title: string;
  onClose(): void;
  children: ReactNode;
  footer?: ReactNode;
}) {
  // The scrim below cannot cover the NATIVE caption controls — hold the
  // titlebar dim claim for as long as this dialog layer is mounted.
  useEffect(() => acquireTitleBarDim(), []);
  useMobileBack(true, onClose);
  return (
    <div className="mx-dialog-layer" role="presentation">
      <section className="mx-dialog" role="dialog" aria-modal="true" aria-label={title}>
        <header>
          <h2>{title}</h2>
          <IconButton icon="close-small" label={t('Close')} size="sm" onClick={onClose} />
        </header>
        <div className="mx-dialog-body">{children}</div>
        {footer && <footer>{footer}</footer>}
      </section>
    </div>
  );
}

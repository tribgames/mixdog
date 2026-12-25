import { LoaderCircle } from 'lucide-react';
import {
  useEffect,
  useId,
  useLayoutEffect,
  useState,
  type KeyboardEvent,
  type ReactNode,
  type Ref,
  type RefObject,
} from 'react';
import { createPortal } from 'react-dom';

import { emptyStateHost } from './empty-state-host';
import { ErrorNotice, type ScreenNotice, screenNoticeProps } from './ErrorNotice';
import { t } from './i18n';
import { scrimDismiss } from './scrim-dismiss';
import { useMobileBack } from './mobile-back';
import { isPhoneSurfaceMarked } from './mobile-surface';
import { acquireTitleBarDim } from './titlebar-dim';
import { DialogCloseGlyphs } from './ui/primitives';

/** The portaled scrim both dialog layers share: a backdrop press or Escape
 *  closes it. */
function dialogLayerPortal(
  className: string,
  host: HTMLElement,
  onClose: () => void,
  children: ReactNode,
  ref?: Ref<HTMLDivElement>
) {
  return createPortal(
    // biome-ignore lint/a11y/noStaticElementInteractions: scrim container; backdrop press and Escape dismissal are delegated here for the dialog inside
    <div
      ref={ref}
      className={className}
      {...scrimDismiss(onClose)}
      onKeyDown={(event) => {
        if (event.key === 'Escape') {
          event.preventDefault();
          event.stopPropagation();
          onClose();
        }
      }}
    >
      {children}
    </div>,
    host
  );
}

/** Keeps Tab / Shift+Tab cycling inside a modal card (its keydown handler). */
export function containDialogTab(event: KeyboardEvent<HTMLElement>) {
  if (event.key !== 'Tab') return;
  const controls = [
    ...event.currentTarget.querySelectorAll<HTMLElement>('button, input, textarea, select, summary'),
  ].filter((control) => !control.matches(':disabled'));
  const first = controls[0];
  const last = controls.at(-1);
  if (event.shiftKey && document.activeElement === first) {
    event.preventDefault();
    last?.focus();
  } else if (!event.shiftKey && document.activeElement === last) {
    event.preventDefault();
    first?.focus();
  }
}

/** Shared lifecycle for dialogs launched from a sidebar destination.
 *  Content keeps its own card and form grammar; this layer owns the portal,
 *  backdrop dismissal, Escape, mobile back, and native title-bar dimming. */
export function SidebarDialogLayer({ onClose, children }: { onClose(): void; children: ReactNode }) {
  useMobileBack(true, onClose);
  useEffect(() => acquireTitleBarDim(), []);
  return dialogLayerPortal('schedules-dialog-layer', document.body, onClose, children);
}

/** Insets the pane's scrim to the room its surface keeps (`--pane-dialog-*`, 30-dialogs.css): the surface stack
 *  less what the conversation gives up beside the session panel (`--session-rail-reserve`, session-rail.css), so the
 *  card centres where the conversation does, clear of the tab strip, the side dock and the panel. */
function centreOnPaneSurface(pane: HTMLElement, layer: HTMLElement): (() => void) | undefined {
  const surface = pane.querySelector<HTMLElement>(':scope > .pane-surface-stack');
  if (!surface) return undefined;
  const place = () => {
    const cell = pane.getBoundingClientRect();
    const room = surface.getBoundingClientRect();
    const reserve = Number.parseFloat(getComputedStyle(pane).getPropertyValue('--session-rail-reserve')) || 0;
    layer.style.setProperty('--pane-dialog-top', `${room.top - cell.top}px`);
    layer.style.setProperty('--pane-dialog-right', `${cell.right - room.right + reserve}px`);
    layer.style.setProperty('--pane-dialog-bottom', `${cell.bottom - room.bottom}px`);
    layer.style.setProperty('--pane-dialog-left', `${room.left - cell.left}px`);
  };
  place();
  const resized = new ResizeObserver(place);
  resized.observe(pane);
  resized.observe(surface);
  const reserved = new MutationObserver(place);
  reserved.observe(pane, { attributes: true, attributeFilter: ['style'] });
  return () => {
    resized.disconnect();
    reserved.disconnect();
  };
}

/** A dialog scoped to the PANE that raised it. The card portals into the anchor's `.pane-cell`
 *  and centers over its conversation (centreOnPaneSurface); the scrim covers only that pane, so sibling panes stay
 *  visible and usable, and the title bar is not dimmed. Falls back to the
 *  window-level layer when the anchor is not inside a pane, and on a phone,
 *  which shows one pane and fills the screen with the dialog. */
export function PaneDialogLayer({
  anchor,
  onClose,
  children,
}: {
  anchor: RefObject<HTMLElement | null>;
  onClose(): void;
  children: ReactNode;
}) {
  const [pane] = useState<HTMLElement | null>(() =>
    isPhoneSurfaceMarked() ? null : (anchor.current?.closest<HTMLElement>('.pane-cell') ?? null)
  );
  const [layer, setLayer] = useState<HTMLDivElement | null>(null);
  useMobileBack(true, onClose);
  useEffect(() => (pane ? undefined : acquireTitleBarDim()), [pane]);
  useLayoutEffect(() => (pane && layer ? centreOnPaneSurface(pane, layer) : undefined), [pane, layer]);
  return dialogLayerPortal(
    pane ? 'pane-dialog-layer' : 'schedules-dialog-layer',
    pane ?? document.body,
    onClose,
    children,
    setLayer
  );
}

/** Editor footer: the error line, an armed two-step delete when the entry is
 *  deletable, the caller's extra actions, then Cancel / Save. */
export function EditorDialogFooter({
  error,
  notice,
  busy,
  onCancel,
  onDelete,
  children,
  saveDisabled = false,
  armDelete = false,
}: {
  error: ScreenNotice;
  /** What stands over the actions about the entry itself (changed elsewhere). */
  notice?: ReactNode;
  busy: boolean;
  onCancel(): void;
  onDelete?(): void;
  children?: ReactNode;
  /** The form is incomplete (e.g. an agent switched on with no model). */
  saveDisabled?: boolean;
  /** Opens with the delete already armed (a row menu's Delete). */
  armDelete?: boolean;
}) {
  const [confirmDelete, setConfirmDelete] = useState(armDelete);
  return (
    <footer>
      {notice}
      {error && <ErrorNotice {...screenNoticeProps(error)} />}
      {onDelete && (
        <button
          type="button"
          className={`danger${confirmDelete ? ' confirming' : ''}`}
          disabled={busy}
          onClick={() => {
            if (!confirmDelete) {
              setConfirmDelete(true);
              return;
            }
            onDelete();
          }}
        >
          {confirmDelete ? t('Confirm delete') : t('Delete')}
        </button>
      )}
      {children}
      <button type="button" className="secondary" disabled={busy} onClick={onCancel}>
        {t('Cancel')}
      </button>
      <button type="submit" disabled={busy || saveDisabled}>
        {t('Save')}
      </button>
    </footer>
  );
}

/** Immediate acknowledgement while a clicked row fetches its editor payload. */
export function SidebarLoadingDialog({
  title,
  onClose,
  dataAttributes,
}: {
  title: string;
  onClose(): void;
  dataAttributes?: Record<`data-${string}`, string>;
}) {
  const titleId = useId();
  return (
    <SidebarDialogLayer onClose={onClose}>
      <section
        className="schedules-dialog sidebar-loading-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        {...dataAttributes}
      >
        <header>
          <h2 id={titleId}>{title}</h2>
          <div className="schedules-dialog-header-actions">
            <button type="button" aria-label={t('Close')} onClick={onClose}>
              <DialogCloseGlyphs />
            </button>
          </div>
        </header>
        <div className="sidebar-dialog-loading mx-empty-state" ref={emptyStateHost} role="status">
          <LoaderCircle size={16} aria-hidden="true" />
          <span>{t('Loading…')}</span>
        </div>
      </section>
    </SidebarDialogLayer>
  );
}

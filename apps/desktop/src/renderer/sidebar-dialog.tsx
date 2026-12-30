import { LoaderCircle } from 'lucide-react';
import { useEffect, useLayoutEffect, useState, type KeyboardEvent, type ReactNode, type RefObject } from 'react';
import { createPortal } from 'react-dom';

import { emptyStateHost } from './empty-state-host';
import { ErrorNotice, type ScreenNotice, screenNoticeProps } from './ErrorNotice';
import { t } from './i18n';
import { scrimDismiss } from './scrim-dismiss';
import { useMobileBack } from './mobile-back';
import { isPhoneSurfaceMarked } from './mobile-surface';
import { centreOnPaneSurface } from './pane-dialog-room';
import { acquireTitleBarDim } from './titlebar-dim';
import { Dialog, DialogFoot } from './ui/dialog';
import { Button } from './ui/primitives';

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
  return createPortal(
    // biome-ignore lint/a11y/noStaticElementInteractions: scrim container; backdrop press and Escape dismissal are delegated here for the dialog inside
    <div
      ref={setLayer}
      className={pane ? 'pane-dialog-layer' : 'schedules-dialog-layer'}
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
    pane ?? document.body
  );
}

/** Editor footer: the error line, then Cancel and the button that submits the form. */
export function EditorDialogFooter({
  error,
  busy,
  main = t('Save'),
  disabled = false,
  onCancel,
}: {
  error: ScreenNotice;
  busy: boolean;
  main?: string;
  /** `main` alone takes no press. */
  disabled?: boolean;
  onCancel(): void;
}) {
  return (
    <DialogFoot left={error && <ErrorNotice {...screenNoticeProps(error)} />}>
      <Button variant="quiet" disabled={busy} onClick={onCancel}>
        {t('Cancel')}
      </Button>
      <Button variant="primary" type="submit" disabled={busy || disabled}>
        {main}
      </Button>
    </DialogFoot>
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
  return (
    <Dialog size="middle" title={title} onClose={onClose} flush>
      <div className="sidebar-dialog-loading mx-empty-state" ref={emptyStateHost} role="status" {...dataAttributes}>
        <LoaderCircle size={16} aria-hidden="true" />
        <span>{t('Loading…')}</span>
      </div>
    </Dialog>
  );
}

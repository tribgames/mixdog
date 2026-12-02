import { ArrowLeft } from 'lucide-react';
import { type PointerEvent as ReactPointerEvent, type ReactNode, useEffect, useRef } from 'react';
import { t } from './i18n';
import { usePhoneSurfaceMarked } from './mobile-surface';

/** A drag on a sheet's head this far down closes the sheet (an expanded tall one collapses first). */
const DISMISS_DRAG = 96;
/** A drag this far up expands a tall sheet. */
const EXPAND_DRAG = 40;
/** Movement under this is a tap on the head (its back step), not a drag. */
const DRAG_SLOP = 6;

/** The close handlers of the open sheets, the newest last. */
const openSheets: Array<() => void> = [];
let scrim: HTMLDivElement | null = null;
/** The current press began on the scrim. A menu opens on the press of its trigger, so the click ending that same
 *  press lands on the scrim that has just appeared under the finger and must not close it. */
let scrimPressed = false;

function closeNewestSheet(): void {
  openSheets.at(-1)?.();
}

function syncScrim(): void {
  if (openSheets.length && !scrim) {
    scrim = document.createElement('div');
    scrim.className = 'mx-sheet-scrim';
    scrim.setAttribute('aria-hidden', 'true');
    scrim.addEventListener('click', () => {
      if (!scrimPressed) return;
      scrimPressed = false;
      closeNewestSheet();
    });
  }
  if (!scrim) return;
  if (!scrim.isConnected) document.body.append(scrim);
  scrim.hidden = openSheets.length === 0;
}

function installSheetListeners(): void {
  if (typeof window === 'undefined') return;
  // Ahead of every menu's outside-press dismissal: a press on the scrim reaches none of them, and the newest sheet
  // closes on that press's click, while the scrim is still under the finger, so the click never lands beneath it.
  window.addEventListener(
    'pointerdown',
    (event) => {
      scrimPressed = scrim !== null && event.target === scrim;
      if (scrimPressed) event.stopImmediatePropagation();
    },
    true
  );
  // A search field focused in a tall sheet takes the room the keyboard leaves.
  window.addEventListener('focusin', (event) => {
    const field = event.target as Element | null;
    if (field?.matches?.('input, textarea')) {
      field.closest('[data-phone-sheet="tall"]')?.setAttribute('data-sheet-expanded', '');
    }
  });
}

installSheetListeners();

/** While `open` on a phone, the menu shows as a bottom sheet (menu-sheets.css `[data-phone-sheet]`) over the one
 *  scrim, and a press on the scrim or a drag down its head calls `close` (the newest sheet's). Returns whether the
 *  phone presentation applies: the caller then marks its panel `data-phone-sheet`, leads it with PhoneSheetHead and
 *  leaves its anchored placement out. */
export function usePhoneSheet(open: boolean, close: () => void): boolean {
  const phone = usePhoneSurfaceMarked();
  const closeRef = useRef(close);
  closeRef.current = close;
  const shown = open && phone;
  useEffect(() => {
    if (!shown) return undefined;
    const entry = () => closeRef.current();
    openSheets.push(entry);
    syncScrim();
    return () => {
      openSheets.splice(openSheets.indexOf(entry), 1);
      syncScrim();
    };
  }, [shown]);
  return phone;
}

type HeadDrag = { pointer: number; startY: number; sheet: HTMLElement; height: number; moved: boolean };

/** A sheet's grip with its title, or with a back step to the level above (a submenu, a drilled pane). Dragging it
 *  moves the sheet: down past DISMISS_DRAG closes it, up past EXPAND_DRAG expands a tall one. */
export function PhoneSheetHead({
  title,
  onBack,
  children,
}: {
  title?: string;
  onBack?: () => void;
  /** A control at the head's end (the context pane's size edit). */
  children?: ReactNode;
}) {
  const drag = useRef<HeadDrag | null>(null);
  const end = (event: ReactPointerEvent<HTMLDivElement>, settle: boolean) => {
    const current = drag.current;
    if (!current || current.pointer !== event.pointerId) return;
    drag.current = null;
    if (!current.moved) return;
    const { sheet } = current;
    sheet.removeAttribute('data-sheet-dragging');
    sheet.style.removeProperty('translate');
    sheet.style.removeProperty('height');
    if (!settle) return;
    const offset = event.clientY - current.startY;
    const tall = sheet.dataset.phoneSheet === 'tall';
    if (offset > DISMISS_DRAG) {
      if (tall && sheet.hasAttribute('data-sheet-expanded')) sheet.removeAttribute('data-sheet-expanded');
      else closeNewestSheet();
    } else if (tall && offset < -EXPAND_DRAG) {
      sheet.setAttribute('data-sheet-expanded', '');
    }
  };
  return (
    <div
      className="mx-sheet-head"
      role="presentation"
      onPointerDown={(event) => {
        const sheet = event.currentTarget.closest<HTMLElement>('[data-phone-sheet]');
        if (event.button !== 0 || !sheet) return;
        drag.current = {
          pointer: event.pointerId,
          startY: event.clientY,
          sheet,
          height: sheet.offsetHeight,
          moved: false,
        };
      }}
      onPointerMove={(event) => {
        const current = drag.current;
        if (!current || current.pointer !== event.pointerId) return;
        const offset = event.clientY - current.startY;
        if (!current.moved) {
          if (Math.abs(offset) < DRAG_SLOP) return;
          current.moved = true;
          event.currentTarget.setPointerCapture(event.pointerId);
          current.sheet.setAttribute('data-sheet-dragging', '');
        }
        if (offset >= 0) {
          current.sheet.style.translate = `0 ${offset}px`;
          current.sheet.style.removeProperty('height');
        } else if (current.sheet.dataset.phoneSheet === 'tall') {
          current.sheet.style.removeProperty('translate');
          current.sheet.style.height = `${current.height - offset}px`;
        }
      }}
      onPointerUp={(event) => end(event, true)}
      onPointerCancel={(event) => end(event, false)}
    >
      {onBack ? (
        <button type="button" className="mx-sheet-back" aria-label={t('Back')} onClick={onBack}>
          <ArrowLeft size={22} aria-hidden="true" />
          <span>{title}</span>
        </button>
      ) : (
        title && (
          <span className="mx-sheet-title" aria-hidden="true">
            {title}
          </span>
        )
      )}
      {children}
    </div>
  );
}

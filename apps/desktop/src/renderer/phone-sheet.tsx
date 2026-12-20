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
/** A sheet dragged away: the entry its exit closes, and the listener waiting for that exit. */
type Leave = { entry: () => void; sheet: HTMLElement; settle: (event: AnimationEvent) => void };
const leaves = new Set<Leave>();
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
  scrim.removeAttribute('data-leaving');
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
  const latest = useRef({ open, phone });
  latest.current = { open, phone };
  const shown = open && phone;
  useEffect(() => {
    if (!shown) return undefined;
    const entry = () => closeRef.current();
    openSheets.push(entry);
    syncScrim();
    return () => {
      openSheets.splice(openSheets.indexOf(entry), 1);
      for (const leave of leaves) {
        if (leave.entry !== entry) continue;
        // Dragged away, then no longer a phone sheet before it was off screen: the dismissal still stands.
        if (latest.current.open && !latest.current.phone) closeRef.current();
        endLeave(leave);
      }
      syncScrim();
    };
  }, [shown]);
  return phone;
}

type HeadDrag = { pointer: number; startY: number; sheet: HTMLElement; height: number; moved: boolean };

/** What a drag put on a sheet, cleared: its offset, its height and its leave. */
function clearDrag(sheet: HTMLElement): void {
  sheet.removeAttribute('data-sheet-leaving');
  sheet.style.removeProperty('translate');
  sheet.style.removeProperty('height');
}

/** Ends a leave wherever it stands: its listeners off, its sheet's and the scrim's marks cleared. */
function endLeave(leave: Leave): void {
  if (!leaves.delete(leave)) return;
  leave.sheet.removeEventListener('animationend', leave.settle);
  leave.sheet.removeEventListener('animationcancel', leave.settle);
  clearDrag(leave.sheet);
  if (leaves.size === 0) scrim?.removeAttribute('data-leaving');
}

/** The exit is over, cut short or never ran: the entry closes, and its hook's cleanup ends the leave. */
function finishLeave(leave: Leave): void {
  leave.sheet.removeEventListener('animationend', leave.settle);
  leave.sheet.removeEventListener('animationcancel', leave.settle);
  if (openSheets.includes(leave.entry)) leave.entry();
  else endLeave(leave);
}

/** The newest sheet, let go past DISMISS_DRAG, slides on from where the finger left it (its inline `translate` stays
 *  under the exit) with the scrim fading beside it, and closes once it is off screen. */
function leaveFromDrag(sheet: HTMLElement): Leave | null {
  const entry = openSheets.at(-1);
  if (!entry) {
    clearDrag(sheet);
    return null;
  }
  const leave: Leave = {
    entry,
    sheet,
    settle: (event) => {
      // A sheet taken out of the page mid-leave closes nothing: PhoneSheetHead's unmount ends its leave.
      if (event.target === sheet && sheet.isConnected && event.animationName === 'mx-sheet-out') finishLeave(leave);
    },
  };
  leaves.add(leave);
  sheet.setAttribute('data-sheet-leaving', '');
  if (openSheets.length === 1) scrim?.setAttribute('data-leaving', '');
  sheet.addEventListener('animationend', leave.settle);
  sheet.addEventListener('animationcancel', leave.settle);
  const exiting = sheet
    .getAnimations()
    .some((animation) => animation instanceof CSSAnimation && animation.animationName === 'mx-sheet-out');
  if (!exiting) finishLeave(leave);
  return leave;
}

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
  const leaving = useRef<Leave | null>(null);
  // A sheet gone mid-leave without its entry closing (a submenu level taken back) leaves the menu under it open.
  useEffect(
    () => () => {
      if (leaving.current) endLeave(leaving.current);
    },
    []
  );
  const end = (event: ReactPointerEvent<HTMLDivElement>, settle: boolean) => {
    const current = drag.current;
    if (!current || current.pointer !== event.pointerId) return;
    drag.current = null;
    if (!current.moved) return;
    const { sheet } = current;
    sheet.removeAttribute('data-sheet-dragging');
    const offset = event.clientY - current.startY;
    const tall = sheet.dataset.phoneSheet === 'tall';
    if (settle && offset > DISMISS_DRAG && !(tall && sheet.hasAttribute('data-sheet-expanded'))) {
      leaving.current = leaveFromDrag(sheet);
      return;
    }
    clearDrag(sheet);
    if (!settle) return;
    if (offset > DISMISS_DRAG) sheet.removeAttribute('data-sheet-expanded');
    else if (tall && offset < -EXPAND_DRAG) sheet.setAttribute('data-sheet-expanded', '');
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

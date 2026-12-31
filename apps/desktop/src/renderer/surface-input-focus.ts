import { type MouseEvent as ReactMouseEvent, useSyncExternalStore } from 'react';
import { registerElements } from './element-registry';
import { isPhoneSurfaceMarked } from './mobile-surface';

const SURFACE_INTERACTIVE_SELECTOR = [
  'a[href]',
  'button',
  'input',
  'textarea',
  'select',
  'option',
  'label',
  'summary',
  "[contenteditable]:not([contenteditable='false'])",
  "[tabindex]:not([tabindex='-1'])",
  "[role='button']",
  "[role='dialog']",
  // An approval card: a press on its body keeps focus there (its Enter / Esc
  // answer it), not pulled to the composer.
  "[role='alertdialog']",
  "[role='link']",
  "[role='listbox']",
  "[role='menu']",
  "[role='menuitem']",
  "[role='option']",
  "[role='slider']",
].join(',');

const SURFACE_KEYBOARD_OWNER_SELECTOR = [
  'input',
  'textarea',
  'select',
  "[contenteditable]:not([contenteditable='false'])",
  '.xterm',
  '.monaco-editor',
  "[role='dialog']",
  // An approval card: Space and Enter on its focused button are the card's.
  "[role='alertdialog']",
  "[role='listbox']",
  "[role='menu']",
  "[role='menuitem']",
  "[role='option']",
].join(',');

/** Touch-first device (phone/tablet): the primary pointer is coarse. On these
 *  surfaces a programmatic focus raises the software keyboard, so
 *  click-anywhere/auto focus grammars must stand down and let only a direct
 *  tap on the field open the keyboard. */
export function touchPrimaryPointer(): boolean {
  return typeof window.matchMedia === 'function' && window.matchMedia('(pointer: coarse)').matches;
}

function subscribePrimaryPointer(listener: () => void): () => void {
  if (typeof window.matchMedia !== 'function') return () => {};
  const query = window.matchMedia('(pointer: coarse)');
  query.addEventListener?.('change', listener);
  return () => query.removeEventListener?.('change', listener);
}

/** Reactive `touchPrimaryPointer()`: follows a device whose primary pointer changes (a tablet's keyboard docked). */
export function useTouchPrimaryPointer(): boolean {
  return useSyncExternalStore(subscribePrimaryPointer, touchPrimaryPointer, () => false);
}

/** Keeps a composer button's press (send/stop) from taking focus off its field
 *  on touch surfaces, where the focus move closes the soft keyboard and resizes
 *  the viewport. Cancelling mousedown keeps the field focused; the click still fires. */
export function holdFieldFocusOnPress(event: ReactMouseEvent<HTMLButtonElement>): void {
  if (!touchPrimaryPointer() && !isPhoneSurfaceMarked()) return;
  const active = document.activeElement;
  if (active instanceof HTMLTextAreaElement && event.currentTarget.form?.contains(active)) event.preventDefault();
}

/** A mouse press on what opens or closes something beside the draft leaves the focus, and a syllable being composed, in the
 *  draft; a finger's press takes it, and with it the keyboard. */
export function keepDraftFocusOnPress(event: ReactMouseEvent): void {
  if (!touchPrimaryPointer() && !isPhoneSurfaceMarked()) event.preventDefault();
}

export function shouldFocusSurfaceInput(
  event: ReactMouseEvent<HTMLElement>,
  ignoredNearestInteractiveSelector = ''
): boolean {
  if (event.button !== 0 || event.defaultPrevented) return false;
  if (touchPrimaryPointer()) return false;
  const target = event.target;
  if (!(target instanceof Element)) return false;
  const interactive = target.closest(SURFACE_INTERACTIVE_SELECTOR);
  if (interactive && (!ignoredNearestInteractiveSelector || !interactive.matches(ignoredNearestInteractiveSelector)))
    return false;
  const selection = window.getSelection?.();
  return !selection || selection.isCollapsed;
}

export const PARKED_SURFACE_SELECTOR = '[inert],[aria-hidden="true"],[data-surface-active="false"]';

/** Every mounted `aria-modal="true"` element, registered as it mounts,
 *  unmounts or flips the attribute: the keydown path never scans the document. */
const modalDialogs = registerElements('[aria-modal="true"]', ['aria-modal']);

/** The topmost presented modal dialog (last in document order), or null.
 *  Parked or presented is read at call time, walking up from each candidate. */
export function presentedModalDialog(): HTMLElement | null {
  const candidates = modalDialogs.list();
  for (let index = candidates.length - 1; index >= 0; index -= 1) {
    if (!candidates[index].closest(PARKED_SURFACE_SELECTOR)) return candidates[index] as HTMLElement;
  }
  return null;
}

export function modalDialogPresented(): boolean {
  return presentedModalDialog() !== null;
}

export function surfaceOwnsKeyboard(target: EventTarget | null): boolean {
  return target instanceof Element && Boolean(target.closest(SURFACE_KEYBOARD_OWNER_SELECTOR));
}

/** `active` has the focus by the user's own doing, and nothing that comes up by itself takes it. A page in a frame has it no
 *  other way (shared/frame-focus.ts). */
export function holdsUserFocus(active: Element | null): boolean {
  return surfaceOwnsKeyboard(active) || Boolean(active?.closest('iframe, .question-card[data-asking]'));
}

export function isTextNavigationTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  if (target.isContentEditable || target instanceof HTMLTextAreaElement) return true;
  return (
    target instanceof HTMLInputElement && ['text', 'search', 'url', 'tel', 'email', 'password'].includes(target.type)
  );
}

export function shouldFocusComposerFromWindowKey(event: KeyboardEvent): boolean {
  if (event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey) return false;
  if (event.key.length !== 1 && event.key !== 'Process' && event.key !== 'Dead') return false;
  // The cheap target test first: typing into the composer itself (every
  // keystroke) must not scan the whole document for modal dialogs.
  if (surfaceOwnsKeyboard(event.target)) return false;
  // Space presses the focused button (the send disc, a menu row); it is not typing.
  if (event.key === ' ' && event.target instanceof Element && event.target.closest('button')) return false;
  return !modalDialogPresented();
}

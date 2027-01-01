// Modal-dialog plumbing shared by the settings dialog and the onboarding wizard.
import { isPhoneSurfaceMarked } from '../mobile-surface';
import { touchPrimaryPointer } from '../surface-input-focus';

export const FOCUSABLE_SELECTOR = [
  'a[href]',
  'button:not([disabled])',
  'input:not([disabled])',
  'select:not([disabled])',
  'textarea:not([disabled])',
  '[tabindex]:not([tabindex="-1"])',
].join(',');

/** True while a portaled combobox menu inside `dialog` is open and owns Escape. */
export function portaledMenuOpen(dialog: HTMLElement | null): boolean {
  return Array.from(
    dialog?.querySelectorAll<HTMLElement>('[role="combobox"][aria-expanded="true"][aria-controls]') || []
  ).some((trigger) => {
    const menu = document.getElementById(trigger.getAttribute('aria-controls') || '');
    return menu?.matches('.mx-menu[role="listbox"]');
  });
}

/** A list or a popover opened in the card answers Escape first. */
export function popupOpen(card: HTMLElement | null): boolean {
  return (
    portaledMenuOpen(card) ||
    Boolean(card?.querySelector('[aria-haspopup]:not([aria-haspopup="false"])[aria-expanded="true"]'))
  );
}

// Markers on body-level nodes: `data-modal-above` (the toast region, the guided tour pointing into a dialog) is never
// made inert; `data-modal-background` (update or connection banner, pairing request) added while a modal is open is
// covered by every open modal and unlocked only when all are closed.
const BACKGROUND_MARK = '[data-modal-background]';
let observer: MutationObserver | null = null;
const listeners = new Set<() => void>();

/** True while a modal covers the window; a pane's own dialog covers no more than its pane. */
export function hasOpenModal(): boolean {
  return openModals.some((modal) => !modal.pane);
}

/** True for the modal that covers all the others: the window's top one before any pane's. */
export function isTopModal(host: HTMLElement): boolean {
  return (openModals.findLast((modal) => !modal.pane) ?? openModals.at(-1))?.host === host;
}

/** The dialog on top of Settings or the first setup, inside it or portaled to the body: it answers the keys first. One
 *  marked `own-keys` (ui/dialog.tsx) does so by itself; for the others Settings and the setup do. */
export function topNestedDialog(): HTMLElement | null {
  return (
    Array.from(document.querySelectorAll<HTMLElement>('[data-settings-nested-dialog]'))
      .filter((node) => !node.closest('[inert]'))
      .at(-1) ?? null
  );
}

/** Calls `listener` whenever a modal opens or closes; returns the unsubscribe. */
export function subscribeModals(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function coverBackground(node: Node): void {
  if (!(node as Element).matches?.(BACKGROUND_MARK)) return;
  for (const modal of openModals) {
    if (!modal.pane && !modal.covered.includes(node as HTMLElement)) modal.covered.push(node as HTMLElement);
  }
  applyModality();
}

function watchBackground(): void {
  if (openModals.length && !observer && typeof window.MutationObserver !== 'undefined') {
    observer = new window.MutationObserver((records) => {
      for (const record of records) for (const node of Array.from(record.addedNodes)) coverBackground(node);
    });
    observer.observe(document.body, { childList: true });
  } else if (!openModals.length && observer) {
    observer.disconnect();
    observer = null;
  }
  for (const listener of listeners) listener();
}

interface OpenModal {
  host: HTMLElement;
  covered: HTMLElement[];
  /** The pane whose rest alone it covers. */
  pane: HTMLElement | undefined;
}
const openModals: OpenModal[] = [];
// Only what this owner made inert: an element already inert belongs to someone
// else (a closed surface) and is never written, so nothing stale is restored.
const captured = new Map<HTMLElement, string | null>();

function coveredBy(host: HTMLElement, pane?: HTMLElement): HTMLElement[] {
  const covered: HTMLElement[] = [];
  for (
    let node: HTMLElement | null = host;
    node && node !== document.body && node !== pane;
    node = node.parentElement
  ) {
    for (const sibling of Array.from(node.parentElement?.children ?? [])) {
      if (sibling !== node && !sibling.matches('.mx-toast-region, [data-modal-above]')) {
        covered.push(sibling as HTMLElement);
      }
    }
  }
  return covered;
}

function applyModality(): void {
  // The top one of the window and of each pane.
  const top = new Map(openModals.map((modal) => [modal.pane, modal.covered]));
  const wanted = new Set([...top.values()].flat());
  for (const [element, ariaHidden] of captured) {
    if (wanted.has(element)) continue;
    element.inert = false;
    if (ariaHidden === null) element.removeAttribute('aria-hidden');
    else element.setAttribute('aria-hidden', ariaHidden);
    captured.delete(element);
  }
  for (const element of wanted) {
    if (!captured.has(element) && !element.inert && element.isConnected) {
      captured.set(element, element.getAttribute('aria-hidden'));
      element.inert = true;
      element.setAttribute('aria-hidden', 'true');
    }
  }
}

/** Registers an open modal whose DOM is `host`; returns its (idempotent)
 *  release. With `pane`, which holds `host`, only the rest of that pane is covered. */
export function openModal(host: HTMLElement, pane?: HTMLElement): () => void {
  const modal = { host, covered: coveredBy(host, pane), pane };
  openModals.push(modal);
  applyModality();
  watchBackground();
  return () => {
    const index = openModals.indexOf(modal);
    if (index < 0) return;
    openModals.splice(index, 1);
    applyModality();
    watchBackground();
  };
}

/** Hands focus back after a modal closes: the opener, else the focused pane's composer, else another visible
 *  composer; nothing if none is usable (gone, disabled, or still inert behind another modal). On a touch or phone
 *  surface only the opener: the composer would raise the on-screen keyboard. */
export function refocusAfterModal(opener: Element | null): void {
  const usable = (element: Element | null | undefined): element is HTMLElement =>
    Boolean(
      element?.isConnected &&
        !(element as HTMLButtonElement).disabled &&
        !element.closest('[inert]') &&
        typeof (element as HTMLElement).focus === 'function'
    );
  const visible = (element: HTMLElement) => element.getClientRects().length > 0;
  const composers =
    touchPrimaryPointer() || isPhoneSurfaceMarked()
      ? []
      : [
          ...document.querySelectorAll<HTMLElement>('.pane-cell.is-focused .composer textarea'),
          ...document.querySelectorAll<HTMLElement>('.composer textarea'),
        ];
  [opener, ...composers.filter(visible)].find(usable)?.focus();
}

const DOCUMENT_POSITION_FOLLOWING = 4;

export function isTabbableControl(control: HTMLElement, root: HTMLElement): boolean {
  if (!control.isConnected || control.inert || control.hidden || control.closest('[inert], [hidden]')) {
    return false;
  }
  const view = control.ownerDocument?.defaultView;
  if (view?.getComputedStyle) {
    const controlStyle = view.getComputedStyle(control);
    if (
      controlStyle.display === 'none' ||
      controlStyle.visibility === 'hidden' ||
      controlStyle.visibility === 'collapse'
    ) {
      return false;
    }
    for (let node = control.parentElement; node && node !== root.parentElement; node = node.parentElement) {
      if (node.inert || node.hidden || view.getComputedStyle(node).display === 'none') {
        return false;
      }
    }
  }
  return true;
}

/** Wraps Tab / Shift+Tab inside `root`; `controls` is its tab order. */
export function trapTab(event: KeyboardEvent, root: HTMLElement, controls: HTMLElement[]): void {
  const activeControls = controls.filter((control) => isTabbableControl(control, root));
  if (!activeControls.length) {
    event.preventDefault();
    root.focus();
    return;
  }
  const first = activeControls[0];
  const last = activeControls[activeControls.length - 1];
  const ownerDoc = root.ownerDocument || document;
  const active =
    ownerDoc.activeElement && ownerDoc.activeElement.nodeType === 1 ? (ownerDoc.activeElement as HTMLElement) : null;
  if (!active || !root.contains(active) || active === root || !isTabbableControl(active, root)) {
    event.preventDefault();
    (event.shiftKey ? last : first).focus();
    return;
  }
  if (event.shiftKey && active === first) {
    event.preventDefault();
    last.focus();
    return;
  }
  if (!event.shiftKey && active === last) {
    event.preventDefault();
    first.focus();
    return;
  }
  const index = activeControls.indexOf(active);
  // When `controls` differs from DOM order (e.g. a hoisted header button),
  // wrap at DOM boundaries too so native Tab/Shift+Tab cannot escape `root`.
  if (event.shiftKey) {
    const hasPrecedingInDom = activeControls.some(
      (other) => other !== active && Boolean(other.compareDocumentPosition(active) & DOCUMENT_POSITION_FOLLOWING)
    );
    if (!hasPrecedingInDom) {
      event.preventDefault();
      (index > 0 ? activeControls[index - 1] : last).focus();
    }
  } else {
    const hasFollowingInDom = activeControls.some(
      (other) => other !== active && Boolean(active.compareDocumentPosition(other) & DOCUMENT_POSITION_FOLLOWING)
    );
    if (!hasFollowingInDom) {
      event.preventDefault();
      (index >= 0 && index + 1 < activeControls.length ? activeControls[index + 1] : first).focus();
    }
  }
}

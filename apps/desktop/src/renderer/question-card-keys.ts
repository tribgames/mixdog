import { modalDialogPresented } from './surface-input-focus';
import { transcriptDockInset } from './transcript-list-dock-inset';
import { isComposerComposing } from './use-composer-ime';

const cards = new Set<HTMLElement>();
let lastPane: Element | null = null;
const paneOf = (node: EventTarget | null): Element | null =>
  node instanceof Element ? node.closest('.pane-leaf') : null;
const rememberPane = (event: Event) => {
  lastPane = paneOf(event.target) ?? lastPane;
};

/** Whether `card` lies wholly inside `viewport`'s visible area, clear of the composer dock over its bottom.
 *  A card laid out at no size is not seen. */
function cardFullyVisible(card: Element, viewport: HTMLElement): boolean {
  const box = card.getBoundingClientRect();
  const view = viewport.getBoundingClientRect();
  if (box.height === 0 || view.height === 0) return false;
  return box.top >= view.top && box.bottom <= view.bottom - transcriptDockInset(viewport);
}

/** Whether `card` sits inside a transcript whose reader has scrolled away from the tail and out of the card's sight. */
export const cardScrolledAway = (card: Element): boolean => {
  const viewport = card.closest<HTMLElement>('.transcript[data-following="false"]');
  return viewport !== null && !cardFullyVisible(card, viewport);
};

const cardReachable = (card: HTMLElement, active: Element | null): boolean =>
  !cardScrolledAway(card) || Boolean(active && card.contains(active));

/** Whether `card` is the one card that answers keys, with focus on `active`. */
export function ownsKeyboard(card: HTMLElement, active: Element | null = document.activeElement): boolean {
  if (!cardReachable(card, active)) return false;
  // Focus in a dialog or anywhere outside the card's conversation (and outside
  // every pane) belongs to that surface. A single-pane layout has no pane
  // element, so the conversation is the scope there.
  const scope = card.closest('.conversation') ?? card;
  if (active && active !== document.body && !paneOf(active) && !scope?.contains(active)) return false;
  // A parked surface (settings, the command surface) keeps a static aria-modal
  // while closed; only a presented dialog owns the keyboard.
  if (modalDialogPresented() || document.querySelector('dialog[open]')) return false;
  const cardPane = paneOf(card);
  const reachable = [...cards].filter((other) => cardReachable(other, active));
  const peers = reachable.filter((other) => paneOf(other) === cardPane);
  const pane = lastPane ?? paneOf(active);
  if (pane ? pane !== cardPane : peers.length !== reachable.length) return false;
  return peers.at(-1) === card;
}

// An IME commit arrives as keyCode 229 even after isComposing has cleared.
export const isImeKey = (event: globalThis.KeyboardEvent): boolean => event.isComposing || event.keyCode === 229;

export const isTypingTarget = (target: EventTarget | null): boolean =>
  target instanceof HTMLInputElement ||
  target instanceof HTMLTextAreaElement ||
  (target instanceof HTMLElement && target.isContentEditable);

/** Route the card's shortcuts to `onKeyDown` while it owns the keyboard;
 *  returns the cleanup. */
export function bindCardKeys(card: HTMLElement, onKeyDown: (event: globalThis.KeyboardEvent) => void): () => void {
  cards.add(card);
  if (!lastPane) lastPane = paneOf(document.activeElement);
  document.addEventListener('pointerdown', rememberPane, true);
  document.addEventListener('focusin', rememberPane, true);
  const listener = (event: globalThis.KeyboardEvent) => {
    // A held Enter (one held since before the card appeared included) arrives
    // as auto-repeats, and each would natively press the card button it lands on.
    const target = event.target instanceof Element ? event.target : null;
    if (event.repeat && event.key === 'Enter' && target?.closest('button, a') && card.contains(target)) {
      event.preventDefault();
      return;
    }
    if (isImeKey(event) || event.repeat || event.metaKey || event.ctrlKey || event.altKey) return;
    // Shift+Enter / Shift+Esc are not Enter / Esc (a newline, a different chord).
    if (event.shiftKey && (event.key === 'Enter' || event.key === 'Escape')) return;
    if (!ownsKeyboard(card)) return;
    onKeyDown(event);
  };
  document.addEventListener('keydown', listener, true);
  return () => {
    cards.delete(card);
    document.removeEventListener('keydown', listener, true);
    if (cards.size === 0) {
      document.removeEventListener('pointerdown', rememberPane, true);
      document.removeEventListener('focusin', rememberPane, true);
      lastPane = null;
    }
  };
}

/** Focus a new card when nothing else holds focus, so its shortcuts work at
 *  once; a user typing in the composer keeps the caret. */
export function focusCardWhenIdle(card: HTMLElement): void {
  if (cardScrolledAway(card)) return;
  const active = document.activeElement;
  if (active && active !== document.body) return;
  card.focus({ preventScroll: true });
}

/** Whether the composer's field holds a draft or a syllable being composed. */
export function composerTyping(field: HTMLElement): boolean {
  const draft =
    field instanceof HTMLTextAreaElement || field instanceof HTMLInputElement ? field.value : field.textContent;
  return Boolean(draft?.trim()) || isComposerComposing(field);
}

/** Focus an approval card at the button it opens on. */
export function focusApprovalCard(card: HTMLElement): void {
  (card.querySelector<HTMLElement>('[data-initial]') ?? card).focus({ preventScroll: true });
}

/** The approval card waiting in the place of this composer, which is not drawn meanwhile (15-approval-prompt.css). */
export const approvalInPlaceOf = (field: HTMLElement): HTMLElement | null =>
  field
    .closest('.composer-region')
    ?.querySelector<HTMLElement>('.composer-island-approval > .approval-prompt:not([data-settled])') ?? null;

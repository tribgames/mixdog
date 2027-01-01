// When a waiting approval card takes the focus, and from when a key may answer it or a question card. No key meant for
// something else ever does: the keys count once they have been the card's for its settle time (KEY_SETTLE_MS).
import { type RefObject, useEffect, useState } from 'react';
import { bindCardKeys, cardScrolledAway, isTypingTarget, ownsKeyboard } from './question-card-keys';
import { FOCUSABLE_SELECTOR } from './settings/dialog-modality';
import { touchPrimaryPointer } from './surface-input-focus';
import { isComposerComposing } from './use-composer-ime';

// A key that answered one card must not answer the next queued one: a card
// takes no key for a moment after it appears or after any card decided.
// 400 ms: long enough that the press that answered one card cannot answer the next, as is common practice.
const KEY_SETTLE_MS = 400;
export let lastDecisionAt = 0;
export const noteApprovalDecision = () => {
  lastDecisionAt = Date.now();
};
/** Milliseconds left of a card's settling since it mounted, or got the keys, at `since`. */
export const settleLeft = (since: number, decidedAt = lastDecisionAt) =>
  Math.max(0, KEY_SETTLE_MS - (Date.now() - Math.max(since, decidedAt)));

export interface ApprovalHold {
  /** False for a card that came up under a draft being typed, or out of sight, until the user Tabs to it or presses it. */
  armed: boolean;
  /** When the keys last became the card's; 0 by the user's own Tab to it or press on it. */
  since: number;
  /** A Space went down on one of its buttons after that; letting it go presses the button. */
  space: boolean;
  /** The user's own Tab, or press on the card, is what moves the focus now. */
  own: boolean;
  /** The keys are the card's. */
  mine: boolean;
  /** When a word was last typed on a question whose keys had settled: the composer takes it, and no key right after it
   *  answers. */
  word: number;
  /** The composer's field the focus goes to as the card leaves. */
  composer?: HTMLElement | null;
}

const holds = new WeakMap<HTMLElement, ApprovalHold>();
const watches = new Set<() => void>();
const OWN_KEY_CONTROLS = [
  'button',
  'a[href]',
  'summary',
  'select',
  'input',
  'textarea',
  'iframe',
  'webview',
  'embed',
  'object',
  'video[controls]',
  'audio[controls]',
  '[contenteditable]:not([contenteditable="false"])',
  '[aria-activedescendant]',
  '.monaco-editor',
  '.xterm',
  '[role="button"]',
  '[role="link"]',
  '[role^="menu"]',
  '[role="tab"]',
  '[role="tablist"]',
  '[role="tree"]',
  '[role="treeitem"]',
  '[role="treegrid"]',
  '[role="grid"]',
  '[role="gridcell"]',
  '[role="listbox"]',
  '[role="option"]',
  '[role="combobox"]',
  '[role="checkbox"]',
  '[role="switch"]',
  '[role="radio"]',
  '[role="radiogroup"]',
  '[role="toolbar"]',
  '[role="spinbutton"]',
  '[role="slider"]',
  '[role="scrollbar"]',
  '[role="textbox"]',
  '[role="searchbox"]',
].join(',');
const PASSIVE_ROLES = new Set([
  'log',
  'region',
  'article',
  'group',
  'document',
  'list',
  'listitem',
  'presentation',
  'none',
  'status',
  'feed',
  'main',
  'complementary',
  'generic',
  'figure',
  // Roles the conversation itself renders around its rows.
  'alert',
  'img',
  'tooltip',
  'note',
  'heading',
  'paragraph',
  'tabpanel',
]);
/** `active` or an ancestor up to `scope` (the card's pane) has key semantics of its own. */
const ownsItsKeys = (active: Element, scope: Element): boolean => {
  if (active.closest(OWN_KEY_CONTROLS)) return true;
  for (let node: Element | null = active; node; node = node === scope ? null : node.parentElement) {
    const role = node.getAttribute('role')?.trim().split(/\s+/)[0];
    if (role && !PASSIVE_ROLES.has(role)) return true;
  }
  return false;
};

export function keysOpen(card: HTMLElement, active: Element | null): boolean {
  if (!active || active === document.body) return true;
  if (isTypingTarget(active)) return false;
  if (card.contains(active)) return true;
  const scope = card.closest('.conversation') ?? card;
  return scope.contains(active) && !ownsItsKeys(active, scope);
}

/** Follows whose the keys are, from `bindCardKeys` on; returns the teardown, which goes after that of the keys. `picks`:
 *  the characters that answer the card. With them it keeps every key from the app while it settles. */
export function watchApprovalKeys(card: HTMLElement, hold: ApprovalHold, picks?: RegExp): () => void {
  const check = () => {
    const active = document.activeElement;
    const reached = document.hasFocus() && (card.contains(active) || (ownsKeyboard(card) && keysOpen(card, active)));
    if (reached && !hold.mine) {
      hold.since = Date.now();
      hold.space = false;
    }
    hold.mine = reached;
  };
  /** The user came to the card on purpose: its keys count at once. */
  const take = () => {
    hold.armed = hold.mine = true;
    hold.since = 0;
  };
  const checkAll = () => {
    for (const again of watches) again();
  };
  const noteKey = (event: KeyboardEvent) => {
    hold.own = event.type === 'keydown' && event.key === 'Tab' && !event.altKey && !event.ctrlKey && !event.metaKey;
    // Words written with no field to take them are meant for a composer, and so is the Enter that ends them.
    const word = event.key.length === 1 && event.key !== ' ' && !event.ctrlKey && !event.metaKey && !event.altKey;
    const typed = isTypingTarget(event.target);
    if (word && !typed && !(picks?.test(event.key) && !questionLeft(hold))) {
      if (picks && !settleLeft(hold.since)) hold.word = Date.now();
      else hold.mine = false;
    }
    // Nothing tells that a control which had the focus is gone: the key that finds it so was meant for it.
    check();
    if (!picks || typed || event.ctrlKey || event.metaKey || event.altKey) return;
    if (event.type !== 'keydown' || !(word ? settleLeft(hold.since) : questionLeft(hold)) || !ownsKeyboard(card))
      return;
    if (!keysOpen(card, document.activeElement)) return;
    event.preventDefault();
    event.stopPropagation();
  };
  const notePointer = (event: PointerEvent) => {
    hold.own = event.type === 'pointerdown' && card.contains(event.target as Node);
    if (hold.own) take();
    else check();
  };
  const noteFocus = (event: FocusEvent) => {
    const inside = card.contains(event.target as Node);
    if (inside && hold.own) return take();
    if (inside && !card.contains(event.relatedTarget as Node | null)) hold.mine = false;
    check();
  };
  const noteLeave = (event: FocusEvent) => {
    if (!event.relatedTarget) check();
  };
  const noteAway = () => {
    hold.own = hold.mine = false;
  };
  hold.mine = false;
  watches.add(check);
  checkAll();
  // Keys ahead of the card's own listener; the focus after the pane it is in has been noted (bindCardKeys).
  window.addEventListener('keydown', noteKey, true);
  window.addEventListener('keyup', noteKey, true);
  document.addEventListener('pointerdown', notePointer, true);
  document.addEventListener('pointerup', notePointer, true);
  document.addEventListener('pointercancel', notePointer, true);
  document.addEventListener('focusin', noteFocus, true);
  document.addEventListener('focusout', noteLeave, true);
  window.addEventListener('focus', check);
  window.addEventListener('blur', noteAway);
  return () => {
    watches.delete(check);
    window.removeEventListener('keydown', noteKey, true);
    window.removeEventListener('keyup', noteKey, true);
    document.removeEventListener('pointerdown', notePointer, true);
    document.removeEventListener('pointerup', notePointer, true);
    document.removeEventListener('pointercancel', notePointer, true);
    document.removeEventListener('focusin', noteFocus, true);
    document.removeEventListener('focusout', noteLeave, true);
    window.removeEventListener('focus', check);
    window.removeEventListener('blur', noteAway);
    checkAll();
  };
}

const questionLeft = (hold: ApprovalHold) => settleLeft(Math.max(hold.since, hold.word));

/** The keys of a waiting question: `answer` hears those that come once it has settled. */
export function bindQuestionKeys(
  card: HTMLElement,
  picks: RegExp,
  answer: (event: globalThis.KeyboardEvent) => void
): () => void {
  const hold: ApprovalHold = { armed: true, since: Date.now(), space: false, own: false, mine: false, word: 0 };
  holds.set(card, hold);
  const unbind = bindCardKeys(card, (event) => {
    if (questionLeft(hold)) return;
    // Where its own keys move the focus, the user moves it.
    hold.own = true;
    answer(event);
  });
  const unwatch = watchApprovalKeys(card, hold, picks);
  return () => {
    unbind();
    unwatch();
  };
}

/** Whether `target` is in a question that takes no key yet: a word begun there was meant for something else. */
export function questionSettling(target: EventTarget | null): boolean {
  const card = target instanceof Element ? target.closest<HTMLElement>('.question-card[data-asking]') : null;
  const hold = card && holds.get(card);
  return Boolean(hold && settleLeft(hold.since));
}

/** Nothing the user can still use holds the focus: the page itself, or a control that is gone or no longer drawn. */
const isLoose = (holder: Element | null): boolean =>
  !holder ||
  holder === document.body ||
  holder === document.documentElement ||
  !holder.isConnected ||
  holder.closest('[inert]') !== null ||
  holder.checkVisibility?.({ visibilityProperty: true }) === false;

/** `holder` as the composer's field of the card's own conversation. */
function ownComposer(card: HTMLElement, holder: Element | null): HTMLElement | null {
  const own =
    holder instanceof HTMLElement &&
    holder.closest('.composer-input-row') !== null &&
    card.closest('.conversation')?.contains(holder);
  return own ? holder : null;
}

function composerTyping(field: HTMLElement): boolean {
  const draft =
    field instanceof HTMLTextAreaElement || field instanceof HTMLInputElement ? field.value : field.textContent;
  return Boolean(draft?.trim()) || isComposerComposing(field);
}

/** Gives a waiting card the focus where nothing else has it, or the composer of its own conversation without a draft.
 *  `arrival`: what had it as the card was drawn, before its commit hid the composer. */
export function focusApprovalCard(card: HTMLElement, arrival: Element | null = document.activeElement): boolean {
  const hold = holds.get(card);
  if (!hold?.armed || card.contains(document.activeElement)) return false;
  const composer = ownComposer(card, arrival);
  if (composer && composerTyping(composer)) {
    // The focus falls to the page with the composer: keys landing there are not meant for the card.
    hold.armed = false;
    return false;
  }
  const active = document.activeElement;
  if (!(isLoose(active) || active === composer)) return false;
  hold.own = false;
  (card.querySelector<HTMLElement>('[data-initial]') ?? card).focus({ preventScroll: true });
  return true;
}

/** The keys go to what the person is asked, a card or a dialog: it took the place of what they were typing in. A draft that
 *  stands in the composer meanwhile is not being typed. */
export function giveKeysTo(asking: HTMLElement): void {
  if (asking.contains(document.activeElement)) return;
  const hold = holds.get(asking);
  if (hold) {
    hold.armed = true;
    hold.own = false;
  }
  const first = asking.hasAttribute('tabindex') ? asking : asking.querySelector<HTMLElement>(FOCUSABLE_SELECTOR);
  (asking.querySelector<HTMLElement>('[data-initial]') ?? first)?.focus({ preventScroll: true });
}

/** As `card` leaves, the focus goes to the composer's `field` in whose place it stands, wherever it was as the card came. */
export function leaveKeysTo(card: HTMLElement, field: HTMLElement): void {
  const hold = holds.get(card);
  if (hold) hold.composer = field;
}

/** The approval card waiting in the place of this composer, which is not drawn meanwhile (15-approval-prompt.css). */
export const approvalInPlaceOf = (field: HTMLElement): HTMLElement | null =>
  field
    .closest('.composer-region')
    ?.querySelector<HTMLElement>('.composer-island-approval > .approval-prompt:not([data-settled])') ?? null;

const phoneSurface = () => document.documentElement.hasAttribute('data-mixdog-mobile-tabs');

/** A card's hold on the focus and the keys, from its arrival on. */
export function useApprovalHold(
  ref: RefObject<HTMLElement | null>,
  decided: boolean,
  arrival: Element | null
): ApprovalHold {
  const [hold] = useState<ApprovalHold>(() => ({
    armed: true,
    since: 0,
    space: false,
    own: false,
    mine: false,
    word: 0,
  }));
  useEffect(() => {
    const card = ref.current;
    if (!card || decided) return undefined;
    holds.set(card, hold);
    if (cardScrolledAway(card)) {
      hold.armed = false;
      return undefined;
    }
    const composer = ownComposer(card, arrival);
    const taken = focusApprovalCard(card, arrival);
    hold.composer = hold.armed && !taken ? null : composer;
    return () => {
      const active = document.activeElement;
      if (!hold.composer?.isConnected || phoneSurface() || touchPrimaryPointer()) return;
      if (active && active !== document.body && !card.contains(active)) return;
      hold.composer.focus({ preventScroll: true });
    };
  }, [ref, decided, arrival, hold]);
  return hold;
}

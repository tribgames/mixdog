import { registerElements } from './element-registry';
import { PARKED_SURFACE_SELECTOR } from './surface-input-focus';

const DIALOG = '[aria-modal="true"], dialog[open]';
/** What waits for the person: an approval or a question not yet answered, and a dialog that blocks the app. A question's
 *  look alone says nothing: a finished handoff and a routine's run have it too. */
const asking = registerElements(`.approval-prompt:not([data-settled]), .question-card[data-asking], ${DIALOG}`, [
  'data-settled',
  'data-asking',
  'aria-modal',
  'open',
]);

/** Hears of one as it enters the document, before anything of it is painted, and as it leaves. */
export const onPersonAsked = asking.subscribe;

export const whatAsksPerson = (): HTMLElement[] =>
  (asking.list() as readonly HTMLElement[]).filter(
    (element) => !element.closest(PARKED_SURFACE_SELECTOR) && element.checkVisibility({ visibilityProperty: true })
  );

/** The one, a dialog first, that takes the place of the page in `face`: a dialog all of its window or conversation, anything
 *  else where it stands over it: one that the expanded pane covers stays unseen, and must not get the keys. A
 *  conversation's pages are drawn outside its pane, over the slot that it keeps for them. */
export function personAskedOver(face: HTMLElement): HTMLElement | null {
  const session = face.closest<HTMLElement>('[data-browser-session-id]')?.dataset.browserSessionId;
  const page = face.closest('.browser-pane-content') ?? face;
  const over = whatAsksPerson().filter((element) => {
    const pane = element.closest('.pane-cell');
    const slots = pane && [...pane.querySelectorAll<HTMLElement>('[data-browser-session-id]')];
    if (slots && !pane.contains(face) && !slots.some((slot) => slot.dataset.browserSessionId === session)) return false;
    if (element.matches(DIALOG)) return true;
    const [one, other] = [element.getBoundingClientRect(), face.getBoundingClientRect()];
    const [left, right] = [Math.max(one.left, other.left), Math.min(one.right, other.right)];
    const [top, bottom] = [Math.max(one.top, other.top), Math.min(one.bottom, other.bottom)];
    if (left >= right || top >= bottom) return false;
    return !page.contains(document.elementFromPoint((left + right) / 2, (top + bottom) / 2));
  });
  return over.findLast((element) => element.matches(DIALOG)) ?? over.at(-1) ?? null;
}

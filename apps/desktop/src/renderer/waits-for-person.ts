import { registerElements } from './element-registry';
import { PARKED_SURFACE_SELECTOR } from './surface-input-focus';

const DIALOG = '[aria-modal="true"], dialog[open]';
/** What waits for the person: an approval or a question not yet answered, and a dialog that blocks the app. */
const asking = registerElements(`.approval-prompt:not([data-settled]), .question-card, ${DIALOG}`, [
  'data-settled',
  'aria-modal',
  'open',
]);

/** Hears of one as it enters the document, before anything of it is painted, and as it leaves. */
export const onPersonAsked = asking.subscribe;

export const whatAsksPerson = (): Element[] =>
  asking
    .list()
    .filter(
      (element) => !element.closest(PARKED_SURFACE_SELECTOR) && element.checkVisibility({ visibilityProperty: true })
    );

/** Whether one takes the place of the page in `face`: a dialog all of its window or conversation, anything else where it
 *  stands. A conversation's pages are drawn outside its pane, over the slot that it keeps for them. */
export function personAskedOver(face: HTMLElement): boolean {
  const session = face.closest<HTMLElement>('[data-browser-session-id]')?.dataset.browserSessionId;
  return whatAsksPerson().some((element) => {
    const pane = element.closest('.pane-cell');
    const slots = pane && [...pane.querySelectorAll<HTMLElement>('[data-browser-session-id]')];
    if (slots && !pane.contains(face) && !slots.some((slot) => slot.dataset.browserSessionId === session)) return false;
    if (element.matches(DIALOG)) return true;
    const [one, other] = [element.getBoundingClientRect(), face.getBoundingClientRect()];
    return one.left < other.right && other.left < one.right && one.top < other.bottom && other.top < one.bottom;
  });
}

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

/** Whether one takes the place of `face`: a dialog all of its window or pane, anything else where it stands. */
export function personAskedOver(face: HTMLElement): boolean {
  return whatAsksPerson().some((element) => {
    const cell = element.closest('.pane-cell');
    if (cell && !cell.contains(face)) return false;
    if (element.matches(DIALOG)) return true;
    const [one, other] = [element.getBoundingClientRect(), face.getBoundingClientRect()];
    return one.left < other.right && other.left < one.right && one.top < other.bottom && other.top < one.bottom;
  });
}

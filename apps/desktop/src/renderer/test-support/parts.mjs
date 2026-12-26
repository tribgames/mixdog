// The app's own parts (ui/) on a rendered page, found by the words a person reads.

const said = (words, title) => (title instanceof RegExp ? title.test(words) : words === title);

/** The open popup (ui/dialog.tsx) with this title; the uppermost one without. */
export const dialogTitled = (title = /./) =>
  [...document.querySelectorAll('.mx-dialog-card')].findLast((card) =>
    said(card.querySelector('.mx-dialog-name > h2').textContent, title)
  ) ?? null;

/** The buttons at a popup's foot, by their words. */
export const footButtons = (card = dialogTitled()) => [...card.querySelectorAll('.mx-dialog-foot button')];
export const footButton = (label, card) => footButtons(card).find((button) => button.textContent.trim() === label);

/** The line (`Row` of ui/group.tsx) with this title. */
export const rowTitled = (title, within = document) =>
  [...within.querySelectorAll('.mx-row')].find((row) =>
    said(row.querySelector('.mixdog-settings__row-title, .mx-row-title')?.textContent ?? '', title)
  ) ?? null;

/** The `Fold` of ui/group.tsx with this title. */
export const foldTitled = (title, within = document) =>
  [...within.querySelectorAll('.mx-fold')].find((fold) =>
    said(fold.querySelector('summary > span').textContent, title)
  ) ?? null;

/** Enter in a field as a browser takes it: a key nobody claims submits the field's form. */
export function enter(field) {
  const { KeyboardEvent } = field.ownerDocument.defaultView;
  const press = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true });
  if (field.dispatchEvent(press)) field.form?.requestSubmit();
}

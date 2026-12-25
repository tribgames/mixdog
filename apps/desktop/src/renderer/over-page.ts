import { OVER_PAGE_FRAME, type OverPagePlace } from '../shared/browser-over-page';

/** Room around the element for its shadow. */
const MARGIN = 10;
let opened = 0;

export interface OverPageCopy {
  place(): OverPagePlace;
  close(): void;
}

/** A page that draws itself natively is above everything of this document. `original`, a control that floats over the
 *  page, is repeated in a view above it: the same look, and a click there is a click on `original`. Null when no view
 *  can be opened. */
export function copyOverPage(original: HTMLElement): OverPageCopy | null {
  const name = `${OVER_PAGE_FRAME}${++opened}`;
  const view = window.open('about:blank', name);
  if (!view) return null;
  const page = view.document;
  const root = document.documentElement;
  for (const style of document.querySelectorAll('link[rel="stylesheet"], style')) {
    page.head.append(page.importNode(style, true));
  }
  const draw = () => {
    for (const { name: attribute } of [...page.documentElement.attributes]) {
      if (!root.hasAttribute(attribute)) page.documentElement.removeAttribute(attribute);
    }
    for (const { name: attribute, value } of root.attributes) page.documentElement.setAttribute(attribute, value);
    page.body.className = document.body.className;
    for (const box of [page.documentElement, page.body]) {
      box.style.setProperty('background', 'transparent', 'important');
      box.style.setProperty('overflow', 'hidden', 'important');
    }
    page.body.style.setProperty('margin', '0', 'important');
    const copy = page.importNode(original, true);
    const { width, height } = original.getBoundingClientRect();
    Object.assign(copy.style, {
      position: 'absolute',
      inset: 'auto',
      left: `${MARGIN}px`,
      top: `${MARGIN}px`,
      width: `${width}px`,
      height: `${height}px`,
      boxSizing: 'border-box',
      transform: 'none',
    });
    page.body.replaceChildren(copy);
  };
  draw();
  page.addEventListener('mousedown', (event) => event.preventDefault());
  page.addEventListener('click', (event) => {
    const button = (event.target as Element).closest('button');
    const at = button ? [...page.querySelectorAll('button')].indexOf(button) : -1;
    original.querySelectorAll('button')[at]?.click();
  });
  const changes = new MutationObserver(draw);
  changes.observe(original, { subtree: true, childList: true, attributes: true, characterData: true });
  changes.observe(root, { attributes: true });
  return {
    place() {
      const { x, y, width, height } = original.getBoundingClientRect();
      const left = Math.max(0, x - MARGIN);
      const top = Math.max(0, y - MARGIN);
      return { name, rect: { x: left, y: top, width: width + 2 * MARGIN, height: height + 2 * MARGIN } };
    },
    close() {
      changes.disconnect();
      view.close();
    },
  };
}

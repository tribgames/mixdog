import { useLayoutEffect, useState, type RefObject } from 'react';

/** Free width the one-line layout needs beyond its items before the card gives
 *  the line back; without it a width on the boundary would flip every resize. */
export const CARD_RETURN_ROOM = 24;
// The route label's divider: 1px plus its 2px margins.
const ROUTE_DIVIDER = 5;

/** Whether the card is wanted: it takes over once the one-line layout's items
 *  (`required`, natural widths) outgrow the line, and gives it back once they
 *  fit with CARD_RETURN_ROOM to spare. */
export function wantsCard(required: number, available: number, card: boolean): boolean {
  return required + (card ? CARD_RETURN_ROOM : 0) > available;
}

const width = (element: Element | null | undefined) => element?.getBoundingClientRect().width ?? 0;

/** The model pill and gauge at their natural width, a label an ellipsis cut
 *  counted in full. The route label and its divider are counted apart. */
function modelControlsWidth(controls: Element | null | undefined): number {
  const modelLabel = controls?.querySelector('.model-route-label');
  let total = 0;
  for (const child of Array.from(controls?.children ?? [])) {
    if (!child.matches('.composer-route-label, .composer-route-divider')) total += width(child);
  }
  return total + Math.max(0, (modelLabel?.scrollWidth ?? 0) - (modelLabel?.clientWidth ?? 0));
}

function oneLineItemsWidth(form: HTMLElement, line: HTMLElement): number {
  const readout = line.querySelector<HTMLElement>(':scope > .composer-usage-readout');
  const pickers = line.querySelector(':scope > .composer-model-line-context');
  const label = line.querySelector('.composer-route-label');
  const controls =
    form.querySelector('.composer-model-line-controls') ?? line.querySelector('.composer-model-line-controls');
  return (
    Number(readout?.dataset.fullWidth ?? 0) +
    (pickers?.scrollWidth ?? 0) +
    (label ? width(label) + ROUTE_DIVIDER : 0) +
    modelControlsWidth(controls)
  );
}

// The line's side padding (`.composer-model-line`), for the card of the "simple"
// style, which has no line under it to measure: the form is as wide as it would be.
const LINE_PADDING = 16;

const composerCardSyncs = new Set<() => void>();

/** Re-measures every active desktop composer's one-line/card fit synchronously
 *  in the caller's layout effect (e.g. when a pane dock opens or closes in the
 *  same commit a conversation reveals). */
export function syncComposerCardLayouts(): void {
  for (const sync of [...composerCardSyncs]) sync();
}

/** Whether a PC composer's one-line layout cannot show every item in full, so
 *  the card (Composer.tsx) is the layout. Measured from the items' natural
 *  widths in either layout, so the answer does not depend on the layout shown. */
export function useOneLineOverflow(
  form: RefObject<HTMLElement | null>,
  active: boolean,
  layoutKey?: unknown,
  observe = active
): boolean {
  const [overflow, setOverflow] = useState(false);
  // biome-ignore lint/correctness/useExhaustiveDependencies: overflow and layoutKey re-bind observers and re-measure synchronously on handoff/reveal
  useLayoutEffect(() => {
    if (!active) {
      setOverflow(false);
      return undefined;
    }
    if (!observe) return undefined;
    const element = form.current;
    if (!element) return undefined;
    const lineOf = () => {
      const next = element.nextElementSibling as HTMLElement | null;
      return next?.matches('.composer-model-line') ? next : null;
    };
    const footer = element.querySelector('.composer-footer');
    const mutationOptions: MutationObserverInit = {
      childList: true,
      subtree: true,
      characterData: true,
      attributes: true,
      attributeFilter: ['data-full-width'],
    };
    let observedLine: HTMLElement | null = null;
    const measure = () => {
      const line = lineOf();
      const boxWidth = line ? line.clientWidth : element.clientWidth;
      // Hidden surfaces (display: none / hidden ancestor) report 0px; wait for reveal.
      if (boxWidth <= 0) return;
      let available = element.clientWidth - LINE_PADDING;
      if (line) {
        const style = window.getComputedStyle(line);
        available = line.clientWidth - Number.parseFloat(style.paddingLeft) - Number.parseFloat(style.paddingRight);
      }
      setOverflow((card) => wantsCard(oneLineItemsWidth(element, line ?? element), available, card));
    };
    // The form exists in every layout and is as wide as the line, so a line
    // that comes or goes never orphans the resize observation.
    const resize = new ResizeObserver(measure);
    resize.observe(element);
    // The model, effort, workflow or readout figures change a width without
    // resizing the line; the controls also move between the card's row and the line.
    const mutation = new MutationObserver(measure);
    if (footer) mutation.observe(footer, mutationOptions);
    const bindLine = () => {
      const line = lineOf();
      if (line === observedLine) return;
      if (observedLine && typeof resize.unobserve === 'function') resize.unobserve(observedLine);
      observedLine = line;
      mutation.disconnect();
      if (footer) mutation.observe(footer, mutationOptions);
      if (line) {
        resize.observe(line);
        mutation.observe(line, mutationOptions);
      }
    };
    bindLine();
    measure();
    composerCardSyncs.add(measure);
    const parent = element.parentElement;
    const siblings = parent
      ? new MutationObserver(() => {
          bindLine();
          measure();
        })
      : null;
    if (siblings && parent) siblings.observe(parent, { childList: true });
    document.fonts?.addEventListener('loadingdone', measure);
    return () => {
      composerCardSyncs.delete(measure);
      resize.disconnect();
      mutation.disconnect();
      siblings?.disconnect();
      document.fonts?.removeEventListener('loadingdone', measure);
    };
  }, [form, active, observe, overflow, layoutKey]);
  return active && overflow;
}

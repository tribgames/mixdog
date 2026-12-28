// What a drag carries, on every surface: the grabbed item itself, torn off its place as a card that follows the pointer
// (desktop/drag-feedback.css). The card lies on a layer of the app's own, because no two systems draw a native drag's
// image alike: Windows fades a large one, Android centres it under the finger.
import { holdAppDrag } from './app-drag';

/** The most a card shows of a tall item; the end of it fades out. */
export const TALLEST_CARD_PX = 240;
/** A card that names what is held, instead of picturing it, hangs beside the pointer. */
const BESIDE_POINTER_PX = 10;

const LINE = ['background-image', 'background-position', 'background-size', 'background-repeat'];
const FRAME = ['border', 'border-radius', 'outline', 'outline-offset'];
/** The marks of where letting go lands (drag-feedback.css): what wears one, the box it is painted on, and how. The card
 *  covers them, so they are drawn again above it. The pane frame (pane-layout.css) lies above the card by itself. */
const MARKS: readonly (readonly [worn: string, box: '' | '::before' | '::after', paint: readonly string[]])[] = [
  ['[data-drop-line="row"][data-drop-position]', '::after', LINE],
  ['.workspace-tab.drop-target-left', '::after', LINE],
  ['.workspace-tab.drop-target-right', '::before', LINE],
  ['.workbench-side-icon-bar > button[data-drop-position]', '', [...LINE, ...FRAME]],
  ['[data-session-drop="true"]:not([data-drop-position])', '::after', FRAME],
  ['.mx-drop-zone', '', FRAME],
  ['.side-view-drop', '::before', LINE],
  // Under the card of a whole view; an icon's own is small, and close to its gap.
  ['.rail-gap[data-returns]', '::after', LINE],
];
const ANY_MARK = MARKS.map(([worn]) => worn).join(', ');

export interface DragLift {
  /** Puts the card where the pointer is, on the next frame. */
  move(x: number, y: number): void;
  /** Out of sight until the next move: the pointer is where the app does not hear it. */
  hide(): void;
  /** Says what is held, or what letting go does, beside the card. */
  name(text: string): void;
  /** Ends with the card gliding to that spot, where `gone` it shrinks away; `landed` once it is there. */
  land(spot: { left: number; top: number; gone?: boolean }, landed: () => void): void;
  end(): void;
}

const LAND_MS = 180;
/** The name stands on the held cell's middle, inside the card's height. */
const NAME = { overPointer: 15, edge: 7, height: 30 };

let current: DragLift | null = null;

/** What moves, loads or answers on its own; a clone of it would too. */
const LIVE = 'video, canvas, iframe, webview, object, embed, audio, img';
const MOVING_IMAGE = /^data:image\/(gif|webp|apng)|\.(gif|webp|apng)([?#]|$)/i;

/** Has a canvas drawn again and calls back at once after, while its pixels can be read. */
type CanvasRedraw = (drawn: () => void) => void;
const redraws = new WeakMap<HTMLCanvasElement, CanvasRedraw>();
/** For a canvas that keeps no picture between its frames (WebGL): a card of it is filled by its next one. */
export function redrawCanvasForLift(canvas: HTMLCanvasElement, redraw: CanvasRedraw): void {
  redraws.set(canvas, redraw);
}

/** What `source` shows now, on a canvas in its place; a frame of another page stays blank. */
function stillOf(source: Element, copy: Element): HTMLCanvasElement {
  const still = document.createElement('canvas');
  for (const { name, value } of copy.attributes)
    if (name === 'class' || name === 'style' || name.startsWith('data-')) still.setAttribute(name, value);
  let size: [number, number] | null = null;
  if (source instanceof window.HTMLVideoElement) size = [source.videoWidth, source.videoHeight];
  else if (source instanceof window.HTMLImageElement) size = [source.naturalWidth, source.naturalHeight];
  else if (source instanceof window.HTMLCanvasElement) size = [source.width, source.height];
  if (size?.[0] && size[1]) {
    [still.width, still.height] = size;
    const draw = () => still.getContext('2d')?.drawImage(source as CanvasImageSource, 0, 0);
    const redraw = redraws.get(source as HTMLCanvasElement);
    if (redraw) redraw(draw);
    else draw();
  }
  return still;
}

/** A picture of `item`: how it looks, with nothing left that runs, loads, or stands in for the item when looked up. */
function pictureOf(item: HTMLElement): HTMLElement {
  const picture = item.cloneNode(true) as HTMLElement;
  const live = item.querySelectorAll(LIVE);
  picture.querySelectorAll(LIVE).forEach((copy, index) => {
    const source = live[index];
    if (copy instanceof window.HTMLImageElement) {
      const { currentSrc, src } = source as HTMLImageElement;
      if (!MOVING_IMAGE.test(currentSrc || src)) return;
    }
    const still = stillOf(source, copy);
    copy.removeAttribute('src');
    copy.replaceWith(still);
  });
  // A radio with a name would take the choice from the item's own.
  for (const named of [picture, ...picture.querySelectorAll('[id], [name]')]) {
    named.removeAttribute('id');
    named.removeAttribute('name');
  }
  picture.removeAttribute('data-lifted');
  picture.classList.add('drag-lift-item');
  return picture;
}

const px = (value: string) => Number.parseFloat(value) || 0;
const isSubgrid = (style: CSSStyleDeclaration) => style.getPropertyValue('grid-template-columns').startsWith('subgrid');

/** Where the columns of `grid` stand on the page, and the gap it keeps between them. A subgrid's are the part of the
 *  grid around it that its content covers; a gap of its own widens or narrows them by half on each side. */
function columnsOf(grid: Element): { gap: number; columns: [left: number, right: number][] } {
  const style = window.getComputedStyle(grid);
  const box = grid.getBoundingClientRect();
  const left = box.left + px(style.borderLeftWidth) + px(style.paddingLeft);
  const right = box.right - px(style.borderRightWidth) - px(style.paddingRight);
  if (isSubgrid(style)) {
    const around = columnsOf(grid.parentElement as Element);
    const gap = style.columnGap === 'normal' ? around.gap : px(style.columnGap);
    const more = (gap - around.gap) / 2;
    const covered = around.columns.filter(([from, to]) => to >= left && from <= right);
    return {
      gap,
      columns: covered.map(([from, to], index) => [
        index === 0 ? left : from + more,
        index === covered.length - 1 ? right : to - more,
      ]),
    };
  }
  const gap = px(style.columnGap);
  let from = left;
  const columns = style.gridTemplateColumns.split(' ').map((size): [number, number] => {
    const column: [number, number] = [from, from + px(size)];
    from = column[1] + gap;
    return column;
  });
  return { gap, columns };
}

/** Gives `picture` as its own the columns `item` takes from the list around it, which is not in the card. A list can
 *  also show a part of a row for what its other rows hold (:has), so the parts shown are the item's. */
function keepColumns(picture: HTMLElement, item: HTMLElement): void {
  const { gap, columns } = columnsOf(item);
  picture.style.gridTemplateColumns = columns.map(([from, to]) => `${to - from}px`).join(' ');
  picture.style.columnGap = `${gap}px`;
  [...picture.children].forEach((part, index) => {
    (part as HTMLElement).style.display = window.getComputedStyle(item.children[index]).display;
  });
}

/** `picture` inside empty copies of the elements around `item`, which take no room: the app's rules for an item in its
 *  place (`.panel .row`) hold for the card. One the rules ask the size of (a container query) keeps that size, and an
 *  item that is not the first or last of its list is not taken for it. */
function inItsPlace(picture: HTMLElement, item: HTMLElement): HTMLElement[] {
  const neighbour = (real: Element | null) =>
    real ? [Object.assign(document.createElement('i'), { hidden: true })] : [];
  let inner = [...neighbour(item.previousElementSibling), picture, ...neighbour(item.nextElementSibling)];
  for (let around = item.parentElement; around && around !== document.body; around = around.parentElement) {
    const shell = around.cloneNode(false) as HTMLElement;
    shell.removeAttribute('id');
    shell.removeAttribute('style');
    for (const name of Array.from(around.style)) {
      if (name.startsWith('--')) shell.style.setProperty(name, around.style.getPropertyValue(name));
    }
    shell.classList.add('drag-lift-shell');
    const style = window.getComputedStyle(around);
    const container = style.getPropertyValue('container-type');
    if (container && container !== 'normal') {
      const inside = (size: number, ...edges: string[]) =>
        `${edges.reduce((left, edge) => left - px(style.getPropertyValue(edge)), size)}px`;
      shell.dataset.liftContainer = '';
      shell.style.setProperty('--shell-width', inside(around.clientWidth, 'padding-left', 'padding-right'));
      shell.style.setProperty('--shell-height', inside(around.clientHeight, 'padding-top', 'padding-bottom'));
    }
    shell.append(...inner);
    inner = [shell];
  }
  return inner;
}

/** The card of `item`, not yet on the page, and how to give its lists the scroll position they have in the item. */
function cardOf(item: HTMLElement, box: DOMRect): { card: HTMLElement; settle(): void } {
  const style = window.getComputedStyle(item);
  const scrolled: [index: number, left: number, top: number][] = [];
  [item, ...item.querySelectorAll('*')].forEach((node, index) => {
    if (node.scrollTop || node.scrollLeft) scrolled.push([index, node.scrollLeft, node.scrollTop]);
  });
  const card = document.createElement('div');
  card.className = 'drag-lift-card';
  const height = Math.min(box.height, TALLEST_CARD_PX);
  if (height < box.height) card.dataset.cut = '';
  card.style.width = `${box.width}px`;
  card.style.height = `${height}px`;
  card.style.setProperty('--lift-width', `${box.width}px`);
  card.style.setProperty('--lift-height', `${box.height}px`);
  // Where a surface sets no radius for its card, the item's own corners stay.
  const own = Number.parseFloat(style.borderTopLeftRadius) ? style.borderRadius : '';
  const radius = style.getPropertyValue('--lift-radius') || own;
  if (radius) card.style.setProperty('--lift-radius', radius);
  const inset = style.getPropertyValue('--lift-inset');
  if (inset) card.style.setProperty('--lift-inset', inset);
  const plate = document.createElement('div');
  plate.className = 'drag-lift-plate';
  const face = document.createElement('div');
  face.className = 'drag-lift-face';
  const picture = pictureOf(item);
  if (isSubgrid(style)) keepColumns(picture, item);
  const nodes = scrolled.length ? [picture, ...picture.querySelectorAll('*')] : [];
  face.append(...inItsPlace(picture, item));
  card.append(plate, face);
  return {
    card,
    settle() {
      for (const [index, left, top] of scrolled) nodes[index].scrollTo?.({ left, top, behavior: 'instant' });
    },
  };
}

/** The part of the page on which `node` is not cut off by what scrolls around it. */
function shownWithin(node: Element): { left: number; top: number; right: number; bottom: number } {
  const shown = { left: 0, top: 0, right: window.innerWidth, bottom: window.innerHeight };
  for (let around = node.parentElement; around && around !== document.body; around = around.parentElement) {
    if (window.getComputedStyle(around).overflow === 'visible') continue;
    const box = around.getBoundingClientRect();
    shown.left = Math.max(shown.left, box.left);
    shown.top = Math.max(shown.top, box.top);
    shown.right = Math.min(shown.right, box.right);
    shown.bottom = Math.min(shown.bottom, box.bottom);
  }
  return shown;
}

/** The mark `node` wears, drawn at the same spot. */
function drawnMark(node: Element, box: string, paint: readonly string[]): HTMLElement {
  const style = window.getComputedStyle(node, box || null);
  let { left, top, width, height } = node.getBoundingClientRect();
  if (box) {
    left += node.clientLeft + px(style.left);
    top += node.clientTop + px(style.top);
    width = px(style.width);
    height = px(style.height);
  }
  const shown = shownWithin(node);
  const mark = document.createElement('div');
  mark.className = 'drag-lift-mark';
  for (const name of paint) mark.style.setProperty(name, style.getPropertyValue(name));
  mark.style.left = `${left}px`;
  mark.style.top = `${top}px`;
  mark.style.width = `${width}px`;
  mark.style.height = `${height}px`;
  const cut = [shown.top - top, left + width - shown.right, top + height - shown.bottom, shown.left - left];
  if (cut.some((edge) => edge > 0))
    mark.style.clipPath = `inset(${cut.map((edge) => `${Math.max(0, edge)}px`).join(' ')})`;
  return mark;
}

/** Lifts `item` off its place where the pointer holds it; its place stays as a gap ([data-lifted]) until `end`. A text
 *  (what is held has no one picture) is a card with that text. The card ends by itself if the item leaves the page. */
export function liftItem(
  item: HTMLElement | string,
  { clientX, clientY }: { clientX: number; clientY: number },
  onEnd?: () => void
): DragLift {
  current?.end();
  const letGo = holdAppDrag();
  const source = typeof item === 'string' ? null : item;
  const layer = document.createElement('div');
  layer.className = 'drag-lift';
  layer.setAttribute('inert', '');
  layer.setAttribute('aria-hidden', 'true');
  let card: HTMLElement;
  let settle: (() => void) | undefined;
  let hold = [BESIDE_POINTER_PX, BESIDE_POINTER_PX];
  if (source) {
    const box = source.getBoundingClientRect();
    // First, for the sizes a surface gives its card while it is lifted.
    source.setAttribute('data-lifted', '');
    ({ card, settle } = cardOf(source, box));
    hold = [box.left - clientX, -Math.min(clientY - box.top, TALLEST_CARD_PX)];
  } else {
    card = document.createElement('div');
    card.className = 'drag-lift-card drag-lift-plate';
    card.textContent = item as string;
  }
  let at = [clientX, clientY];
  const place = () => {
    card.style.transform = `translate(${at[0] + hold[0]}px, ${at[1] + hold[1]}px)`;
  };
  place();
  const marks = document.createElement('div');
  layer.append(card, marks);
  document.body.append(layer);
  settle?.();

  let shown = true;
  let frame = 0;
  let marksChanged = false;
  let marked = new Set<Node>();
  const drawMarks = () => {
    marksChanged = false;
    const worn = MARKS.flatMap(([selector, box, paint]) =>
      [...document.querySelectorAll(selector)].map((node) => ({ node, drawn: drawnMark(node, box, paint) }))
    );
    marked = new Set(worn.map(({ node }) => node));
    marks.replaceChildren(...worn.map(({ drawn }) => drawn));
    // The mark of a side view glides to its next place: the copy goes along until both rest.
    if (worn.some(({ node }) => node.getAnimations().length > 0)) onMarks();
  };
  const paint = () => {
    frame = 0;
    if (marksChanged) drawMarks();
    place();
    layer.style.opacity = shown ? '' : '0';
  };
  const soon = () => {
    if (!frame) frame = requestAnimationFrame(paint);
  };
  const onMarks = () => {
    marksChanged = true;
    soon();
  };
  const isMark = (node: Node) => marked.has(node) || (node.nodeType === 1 && (node as Element).matches(ANY_MARK));
  const observer = new window.MutationObserver((records) => {
    if (source && !source.isConnected) {
      lift.end();
      return;
    }
    const changed = records.some(({ type, target, addedNodes, removedNodes }) =>
      type === 'attributes' ? isMark(target) : [...addedNodes, ...removedNodes].some(isMark)
    );
    if (changed) onMarks();
  });
  observer.observe(document.body, {
    subtree: true,
    childList: true,
    attributeFilter: ['data-drop-position', 'data-session-drop', 'data-drop-slot', 'class'],
  });
  const onScroll = () => {
    if (marked.size) onMarks();
  };
  window.addEventListener('scroll', onScroll, true);
  let label: HTMLElement | null = null;
  /** The drag is over; the card is still there. */
  const letGoOf = (): boolean => {
    if (current !== lift) return false;
    current = null;
    letGo();
    cancelAnimationFrame(frame);
    observer.disconnect();
    window.removeEventListener('scroll', onScroll, true);
    return true;
  };
  const clear = () => {
    layer.remove();
    source?.removeAttribute('data-lifted');
  };
  const lift: DragLift = {
    move(x, y) {
      at = [x, y];
      shown = true;
      soon();
    },
    hide() {
      shown = false;
      soon();
    },
    name(text) {
      if (!label) {
        label = document.createElement('div');
        label.className = 'drag-lift-name';
        const lowest = card.offsetHeight - NAME.height - NAME.edge;
        label.style.top = `${Math.max(NAME.edge, Math.min(-hold[1] - NAME.overPointer, lowest))}px`;
        card.append(label);
      }
      label.textContent = text;
    },
    land({ left, top, gone = false }, landed) {
      if (!letGoOf()) return landed();
      onEnd?.();
      label?.remove();
      marks.remove();
      layer.style.opacity = '';
      place();
      // The caller hides what stands there until the card is on it.
      source?.removeAttribute('data-lifted');
      const over = () => {
        clear();
        landed();
      };
      if (!card.animate || window.matchMedia?.('(prefers-reduced-motion: reduce)').matches) return over();
      card.animate(
        [
          { transform: card.style.transform },
          { transform: `translate(${left}px, ${top}px)${gone ? ' scale(0.3)' : ''}`, opacity: gone ? 0 : 1 },
        ],
        { duration: LAND_MS, easing: 'cubic-bezier(0.2, 0.8, 0.2, 1)', fill: 'forwards' }
      ).onfinish = over;
    },
    end() {
      if (!letGoOf()) return;
      clear();
      onEnd?.();
    },
  };
  current = lift;
  return lift;
}

/** The card of the drag that runs now, whoever began it. */
export const currentLift = (): DragLift | null => current;

let blank: HTMLImageElement | null = null;
/** An empty image. Made with the module: one still loading at its first drag would leave the browser's own on show. */
function blankImage(): HTMLImageElement {
  if (!blank) {
    blank = document.createElement('img');
    blank.src = 'data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7';
  }
  return blank;
}
if (typeof document !== 'undefined') blankImage();

/** Keeps a native drag's own picture out of sight, for a drag that has something of the app's to show. */
export function hideDragImage(transfer: DataTransfer | null): void {
  transfer?.setDragImage(blankImage(), 0, 0);
}

let started: DragEvent | null = null;

/** Lifts `item` (see liftItem) for the native drag that `event`, its dragstart, begins. Where a list's own order and a
 *  pane drag both start from one row, the first to lift it does. */
export function liftNativeDrag(event: DragEvent, item: HTMLElement | string): void {
  if (event === started) return;
  started = event;
  hideDragImage(event.dataTransfer);
  const follow = (over: DragEvent) => {
    // Chromium sends a stray (0, 0) while crossing nested targets.
    if (over.clientX || over.clientY) lift.move(over.clientX, over.clientY);
  };
  const leave = (left: DragEvent) => {
    if (!left.relatedTarget) lift.hide();
  };
  const hide = () => lift.hide();
  const end = () => lift.end();
  const origin = event.target as EventTarget;
  const lift = liftItem(item, event, () => {
    window.removeEventListener('dragover', follow, true);
    window.removeEventListener('dragleave', leave, true);
    window.removeEventListener('blur', hide);
    window.removeEventListener('drop', end, true);
    origin.removeEventListener('dragend', end);
  });
  window.addEventListener('dragover', follow, true);
  window.addEventListener('dragleave', leave, true);
  window.addEventListener('blur', hide);
  window.addEventListener('drop', end, true);
  // On the source itself: one taken out of the document mid-drag hears its dragend where the window does not.
  origin.addEventListener('dragend', end);
}

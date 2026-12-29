// What a part measures of its own drawing, read where the browser has just laid the frame out and not painted it yet. Read
// in an effect instead, each part that measures after another wrote has the whole page laid out in the middle of a commit.

/** Reads the page. What it returns writes what follows from it, once every part told in the same pass has read. */
type LayoutRead = () => (() => void) | undefined;

export interface LayoutReader {
  /** Reads once `element` has a size on the page, and again whenever that changes. */
  observe(element: Element): void;
  unobserve(element: Element): void;
  /** Reads again before the next paint: what changed resizes none of the observed elements. */
  again(): void;
  disconnect(): void;
}

interface Watched {
  readonly observer: ResizeObserver;
  readonly reads: Set<LayoutRead>;
  width: number;
  height: number;
}

const watched = new WeakMap<Element, Watched>();
/** Those to be told at the next pass whether a size changed or not. */
const asked = new Set<LayoutRead>();
/** One observer for a document's readers: they are told together, so none reads after another wrote. */
const observers = new WeakMap<Document, ResizeObserver>();
let laidOut = false;

/** The frame under way is laid out and not painted yet: a reader asked to read again now may be told a frame late. */
export const frameLaidOut = (): boolean => laidOut;

/** To be called by every other observer of size that writes to the page. */
export function noteFrameLaidOut(): void {
  if (laidOut) return;
  laidOut = true;
  setTimeout(() => {
    laidOut = false;
  });
}

/** Those that put the view where it belongs. */
const placers = new Map<LayoutRead, LayoutReader>();
/** The frame whose pass the placers were promised, until it comes. */
let promised: CSSNumberish | null = null;

/** Called in an animation frame that is about to change rows, as every frame of a reply streaming in: those who place
 *  the view are told in this frame's pass, and may leave the change to it (`placesAhead`). */
export function promisePlacing(): void {
  promised = document.timeline?.currentTime ?? null;
  for (const reader of placers.values()) reader.again();
}

/** The pass promised to this frame is still to come. Not known of a change no frame told of beforehand: it may come from
 *  another observer of size, after the layout, and one that asks to be told again then is told a frame late. */
export const placesAhead = (): boolean => promised !== null && promised === document.timeline.currentTime;

function onLaidOut(entries: ResizeObserverEntry[]): void {
  noteFrameLaidOut();
  promised = null;
  const told = new Set<LayoutRead>();
  for (const { target, contentRect } of entries) {
    const entry = watched.get(target);
    if (!entry) continue;
    const resized = entry.width !== contentRect.width || entry.height !== contentRect.height;
    entry.width = contentRect.width;
    entry.height = contentRect.height;
    for (const read of entry.reads) if (resized || asked.has(read)) told.add(read);
  }
  const writes: (() => void)[] = [];
  for (const read of told) {
    if (!placers.has(read)) continue;
    told.delete(read);
    asked.delete(read);
    read()?.();
  }
  for (const read of told) {
    asked.delete(read);
    const write = read();
    if (write) writes.push(write);
  }
  for (const write of writes) write();
}

/** Has `element` told at the next pass, resized or not. */
function tellAgain(element: Element): void {
  const observer = watched.get(element)?.observer;
  observer?.unobserve(element);
  observer?.observe(element);
}

/** `places`: the read puts the view where it belongs (the list its end, or its reader's place), and the others read what
 *  it wrote. */
export function layoutReader(read: LayoutRead, places = false): LayoutReader {
  const elements = new Set<Element>();
  const unobserve = (element: Element): void => {
    const entry = watched.get(element);
    if (!elements.delete(element) || !entry) return;
    entry.reads.delete(read);
    if (entry.reads.size > 0) return;
    entry.observer.unobserve(element);
    watched.delete(element);
  };
  const reader: LayoutReader = {
    observe(element) {
      if (elements.has(element)) return;
      elements.add(element);
      asked.add(read);
      const known = watched.get(element);
      if (known) {
        known.reads.add(read);
        tellAgain(element);
        return;
      }
      let observer = observers.get(element.ownerDocument);
      if (!observer) {
        observer = new ResizeObserver(onLaidOut);
        observers.set(element.ownerDocument, observer);
      }
      watched.set(element, { observer, reads: new Set([read]), width: 0, height: 0 });
      observer.observe(element);
    },
    unobserve,
    again() {
      asked.add(read);
      const [first] = elements;
      if (first) tellAgain(first);
    },
    disconnect() {
      for (const element of [...elements]) unobserve(element);
      asked.delete(read);
      placers.delete(read);
    },
  };
  if (places) placers.set(read, reader);
  return reader;
}

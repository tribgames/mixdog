import { type RefObject, useLayoutEffect, useMemo } from 'react';
import { reducedMotion } from './markdown-stream-fade';

/** The time constant a row's way to its place eases by. */
const GLIDE_MS = 120;
/** The rate of the critically damped spring that keeps it: the quickest that never goes past the place. */
const RATE = 2 / GLIDE_MS;
/** A line of the reply, and the first line of a paragraph with the gap over it: a row stands at most one and a half of
 *  what came behind its place. */
const LINE_PX = 26;
const PARAGRAPH_PX = 40;
const LINES_BEHIND = 1.5;
/** Nearer and slower than this (px, px a ms) a row rests. */
const REST_PX = 0.25;
const REST_SPEED = 0.02;
/** A move under this is the rounding of the end to a device pixel. */
const MOVED_PX = 1;
/** A row at rest takes less than this at once: no line is that low, and it is the last step of something that eased. */
const STARTS_PX = 4;
/** Wider than anything a row draws outside its box: only its foot is cut. */
const UNCUT_PX = 6000;

/** How far below its place something is drawn (above 0: lower), and how fast that changes. */
export interface Glide {
  x: number;
  v: number;
}

/** `glide`, `ms` later. */
export function easeGlide(glide: Glide, ms: number): void {
  const toward = glide.v + RATE * glide.x;
  const left = Math.exp(-RATE * ms);
  glide.x = (glide.x + toward * ms) * left;
  glide.v = (glide.v - RATE * toward * ms) * left;
  if (Math.abs(glide.x) < REST_PX && Math.abs(glide.v) < REST_SPEED) {
    glide.x = 0;
    glide.v = 0;
  }
}

/** The place of `glide` moved up by `px` (below 0: down): it goes on from where it is drawn at the speed it had. */
export function moveGlide(glide: Glide, px: number): void {
  const line = Math.min(PARAGRAPH_PX, Math.max(LINE_PX, Math.abs(px)));
  const most = Math.max(LINES_BEHIND * line, Math.abs(glide.x));
  const x = Math.max(-most, Math.min(most, glide.x + px));
  // What is more than it may lag is taken at once, and it goes on from there as fast as it can without passing its place.
  const full = -RATE * x;
  const speed = x === glide.x + px ? glide.v : full;
  glide.x = x;
  if (x === 0) glide.v = 0;
  else glide.v = x > 0 ? Math.max(speed, full) : Math.min(speed, full);
}

const drawnBelow = new WeakMap<Element, number>();

/** How far below its place the transcript row around `node` is drawn right now: what a rect read there is off by. */
export function glideOffset(node: Node | null): number {
  const from = node?.nodeType === 1 ? (node as Element) : node?.parentElement;
  const row = from?.closest('.transcript-virtual-row');
  return (row && drawnBelow.get(row)) ?? 0;
}

interface RowPlace {
  row: HTMLElement;
  /** Where its box and what it shows first begin, under the top of the view, wherever it is drawn. */
  top: number;
  shows: number;
  /** Nothing is drawn over its box: the working band. */
  band: boolean;
  /** The last call it shows. */
  item: { element: Element; top: number } | null;
}

function placeOf(row: HTMLElement, viewTop: number): RowPlace | null {
  const content = row.firstElementChild as HTMLElement | null;
  if (!content) return null;
  const from = viewTop + (drawnBelow.get(row) ?? 0);
  const top = content.getBoundingClientRect().top - from;
  let first = content.firstElementChild;
  if (first?.classList.contains('turn-work-sign')) first = first.nextElementSibling;
  // What shows nothing has no place of its own.
  const box = first?.getBoundingClientRect();
  const shows = box && (box.width > 0 || box.height > 0) ? box.top - from : top;
  const { tag } = content.dataset;
  const calls = tag === 'ToolActivity' ? content.getElementsByClassName('tool-activity-item') : [];
  const element = calls[calls.length - 1];
  const call = element?.getBoundingClientRect();
  return {
    row,
    top,
    shows,
    band: tag === 'Thinking' || tag === 'BandRest',
    item: element && call && call.height > 0 ? { element, top: call.top - from } : null,
  };
}

/** The rows of a followed transcript glide to their places. The end pin puts them there at once, and each row in view is
 *  drawn where it stood, easing from there: what moved together glides together, and what stood still (the working band, a
 *  row whose own step came over it) stands. Only the picture lags. The offsets, the heights and the scroll are the ones
 *  the pin wrote, and what reads a row's place on the page reads it through `still`, or less `glideOffset`. */
export function useEndGlide(viewport: RefObject<HTMLElement | null>, spacer: RefObject<HTMLElement | null>) {
  const glide = useMemo(() => {
    const gliding = new Map<HTMLElement, Glide>();
    /** The rows in view as last pinned, the last one first. */
    let places: readonly RowPlace[] = [];
    /** The rows still stand there: what the next pin moves may glide. */
    let known = false;
    let size = '';
    /** The last pin was made behind the entry's cover: nobody saw the rows where it left them. */
    let unshown = true;
    let frame: { view: Window; id: number } | null = null;
    let at = 0;
    /** What this frame has moved each row up by, move for move: at once (`jumped`) and as a glide (`given`). */
    const moved = new Map<HTMLElement, { jumped: number; given: number; at: number }[]>();
    /** The rows no frame has painted yet, and when they came: they have no place to glide from. */
    const unseen = new Map<HTMLElement, number>();

    /** A row's place moved up by `px`. Of two moves against each other in one frame only what is left of them shows. */
    const move = (row: HTMLElement, px: number, glides: boolean) => {
      const own = { jumped: 0, given: 0, at: row.ownerDocument.defaultView?.performance.now() ?? 0 };
      const others = moved.get(row) ?? [];
      const other = others.reduce((sum, { jumped, given }) => sum + (glides ? jumped : given), 0);
      moved.set(row, [...others, own]);
      const glide = gliding.get(row) ?? { x: 0, v: 0 };
      const back = Math.sign(px) * Math.min(Math.abs(px), Math.max(0, -Math.sign(px) * other));
      if (glides) own.jumped += back;
      else {
        own.given += back;
        if (back !== 0) moveGlide(glide, back);
      }
      const left = px - back;
      if (glides && left !== 0) {
        const from = glide.x;
        moveGlide(glide, left);
        own.given += glide.x - from;
        own.jumped += left - (glide.x - from);
      } else if (!glides) own.jumped += left;
      if (glide.x !== 0 || glide.v !== 0) gliding.set(row, glide);
    };

    /** The rows cut at their foot. */
    const cut = new Set<HTMLElement>();
    const uncut = (row: HTMLElement) => {
      if (cut.delete(row)) row.style.removeProperty('clip-path');
    };
    const rest = (row: HTMLElement) => {
      drawnBelow.delete(row);
      row.style.removeProperty('transform');
      row.style.removeProperty('will-change');
    };
    /** Draws every row where its glide has it, cut where it would reach over what stands under it: no cut outlasts the
     *  glides. */
    const draw = () => {
      if (gliding.size === 0) {
        for (const row of cut) uncut(row);
        return;
      }
      let under = Number.POSITIVE_INFINITY;
      let foot = Number.POSITIVE_INFINITY;
      for (const { row, top, shows, band } of places) {
        const glide = gliding.get(row);
        const x = glide ? Number(glide.x.toFixed(2)) : 0;
        if (glide) {
          drawnBelow.set(row, x);
          row.style.willChange = 'transform';
          row.style.transform = `translateY(${x}px)`;
        }
        const over = foot + x - under;
        if (over > 0) {
          cut.add(row);
          row.style.clipPath = `inset(-${UNCUT_PX}px -${UNCUT_PX}px ${over.toFixed(2)}px -${UNCUT_PX}px)`;
        } else uncut(row);
        under = Math.min(under, (band ? top : shows) + x);
        foot = top;
      }
    };
    /** What is not in `places`, out of view or off the page, has nothing left to show. */
    const restOthers = () => {
      const near = new Set(places.map(({ row }) => row));
      for (const row of cut) if (!near.has(row)) uncut(row);
      for (const row of gliding.keys())
        if (!near.has(row)) {
          gliding.delete(row);
          rest(row);
        }
    };
    /** The rows over `row`, nearest first. */
    function* rowsOver(row: Element | null | undefined): Generator<HTMLElement> {
      for (let at = row?.previousElementSibling; at?.classList.contains('transcript-virtual-row'); ) {
        if ((at as HTMLElement).dataset.pinnedOutside !== 'true') yield at as HTMLElement;
        at = at.previousElementSibling;
      }
    }
    const stop = () => {
      frame?.view.cancelAnimationFrame(frame.id);
      frame = null;
    };
    const land = () => {
      stop();
      for (const row of gliding.keys()) rest(row);
      for (const row of cut) uncut(row);
      gliding.clear();
      moved.clear();
      unseen.clear();
    };
    const step = (now: number) => {
      frame = null;
      // What was done before this frame began has been painted.
      for (const [row, moves] of moved) {
        const left = moves.filter((own) => own.at >= now);
        if (left.length > 0) moved.set(row, left);
        else moved.delete(row);
      }
      for (const [row, came] of unseen) if (came < now) unseen.delete(row);
      const ms = Math.max(0, now - at);
      at = now;
      for (const [row, glide] of gliding) {
        easeGlide(glide, ms);
        if (glide.x !== 0 && row.isConnected) continue;
        gliding.delete(row);
        rest(row);
      }
      draw();
      schedule();
    };
    const schedule = () => {
      const view = viewport.current?.ownerDocument.defaultView;
      if (frame || gliding.size + moved.size + unseen.size === 0 || !view) return;
      frame = { view, id: view.requestAnimationFrame(step) };
    };

    /** The rows in view stand where the pin left them. `glides`: they are drawn on from where they stood before it. */
    const follow = (glides: boolean) => {
      const element = viewport.current;
      const view = element?.ownerDocument.defaultView;
      if (!element || !view) return;
      const box = element.getBoundingClientRect();
      const resized = size !== `${box.width} ${box.height}`;
      size = `${box.width} ${box.height}`;
      const was = new Map(known ? places.map((place) => [place.row, place]) : []);
      const now: RowPlace[] = [];
      for (const row of rowsOver(spacer.current?.lastElementChild)) {
        const place = placeOf(row, box.top);
        if (!place) continue;
        now.push(place);
        // As far above the view as a glide draws a row lower, before this move and after it.
        if (place.top < -2 * LINES_BEHIND * PARAGRAPH_PX) break;
      }
      places = now;
      known = true;
      const covered = element.style.visibility === 'hidden' || element.closest('[data-transcript-entering="true"]');
      const lifted = unshown;
      unshown = Boolean(covered);
      if (resized || covered || lifted || element.ownerDocument.hidden || reducedMotion()) {
        land();
        return;
      }
      // A call that comes in over one shown already takes its room at once, from what stands over it: gliding, it would
      // first push that one down.
      let atOnce = 0;
      for (const { row, shows, item } of now) {
        const before = was.get(row);
        if (!before && was.size > 0) unseen.set(row, view.performance.now());
        if (!before || unseen.has(row)) continue;
        const up = before.shows - shows;
        if (item && before.item?.element === item.element) {
          const inside = up - (before.item.top - item.top) - atOnce;
          if (Math.abs(inside) >= MOVED_PX) atOnce += inside;
        }
        for (const [px, slow] of [
          [atOnce, false],
          [up - atOnce, glides],
        ] as const)
          if (Math.abs(px) >= MOVED_PX) move(row, px, slow && (gliding.has(row) || Math.abs(px) >= STARTS_PX));
      }
      restOthers();
      if (gliding.size + cut.size === 0) {
        schedule();
        return;
      }
      // A new row goes with the one it came over: no room shows between the two. The working band stands apart as it is.
      let under: HTMLElement | undefined;
      for (const { row, band } of now) {
        if (!unseen.has(row)) {
          if (was.has(row) && !band) under = row;
          continue;
        }
        const along = under && gliding.get(under);
        if (along) gliding.set(row, { ...along });
        else if (gliding.delete(row)) rest(row);
      }
      draw();
      if (!frame) at = view.performance.now();
      schedule();
    };

    /** Runs `read` with every row drawn at its place. */
    const still = <T>(read: () => T): T => {
      const drawn = [...gliding.keys()].filter((row) => row.style.transform);
      if (drawn.length === 0) return read();
      const lower = drawn.map((row) => {
        const px = drawnBelow.get(row) ?? 0;
        row.style.removeProperty('transform');
        drawnBelow.delete(row);
        return px;
      });
      try {
        return read();
      } finally {
        for (const [index, row] of drawn.entries()) {
          if (!gliding.has(row)) continue;
          drawnBelow.set(row, lower[index] ?? 0);
          row.style.transform = `translateY(${lower[index]}px)`;
        }
      }
    };
    return {
      follow,
      still,
      /** Every row is drawn at its place from now on. */
      land,
      /** The rows no longer stand as the last pin left them: the next one moves nothing. What glides glides on, and the
       *  rows over it with it: the reader may scroll them into view. */
      forget: () => {
        known = false;
        const top = places.at(-1)?.row;
        const glide = top?.isConnected && gliding.get(top);
        const box = viewport.current?.getBoundingClientRect();
        if (!glide || !box) return;
        const above = [...rowsOver(top)];
        if (above.length === 0) return;
        // The reader may have scrolled since the pin: the rows are drawn by places all read under one scroll.
        places = [...rowsOver(spacer.current?.lastElementChild)].flatMap((row) => placeOf(row, box.top) ?? []);
        for (const row of above) gliding.set(row, { ...glide });
        restOthers();
        draw();
      },
    };
  }, [spacer, viewport]);
  useLayoutEffect(() => glide.land, [glide]);
  return glide;
}

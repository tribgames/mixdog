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
/** What is drawn, or cut, lies no farther than this from where the spring has it. */
const CLOSE_PX = 0.03;
/** The longest stretch drawn straight: a row comes to rest within one. */
const STRAIGHT_MS = 12;
/** Such a row is cut by its own box, or masked, where it stands: its content does not move within it. */
const CUTS_ITSELF = '[data-disclosure-animating], [data-leaving]';
/** Text runs on in it: no part of it changes over another. */
const RUNS_ON = 'p, pre, h1, h2, h3, h4, h5, h6';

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

const STILL: Readonly<Glide> = { x: 0, v: 0 };
const rests = ({ x, v }: Glide): boolean => Math.abs(x) < REST_PX && Math.abs(v) < REST_SPEED;
/** `a` as seen from what glides by `b`: a spring of the same rate. */
const apart = (a: Glide, b: Glide): Glide => ({ x: a.x - b.x, v: a.v - b.v });
const eased = (glide: Glide, ms: number): Glide => {
  const later = { ...glide };
  easeGlide(later, ms);
  return later;
};

/** A row reaches over another by `over` px and what `glide` adds to them. */
export interface Cut {
  over: number;
  glide: Glide;
}

/** Whether the row reaches over the other now or at any time from now. */
export function reaches({ over, glide: { x, v } }: Cut): boolean {
  if (over + Math.max(x, 0) > CLOSE_PX) return true;
  const toward = v + RATE * x;
  const turns = v / (RATE * toward);
  return turns > 0 && over + (toward / RATE) * Math.exp(-RATE * turns) > CLOSE_PX;
}

const cutBy = (px: number): string => `inset(-${UNCUT_PX}px -${UNCUT_PX}px ${px.toFixed(3)}px -${UNCUT_PX}px)`;

/** `glide` until it rests, and the cuts that change meanwhile, as frames with straight lines between them: the way every
 *  browser's compositor draws. They lie close where it bends. */
export function glideFrames(glide: Glide, cuts: readonly Cut[] = []): { ms: number; frames: Keyframe[] } {
  const springs = [glide, ...cuts.map((cut) => cut.glide)];
  const drawn: { at: number; transform: string; clipPath?: string }[] = [];
  for (let at = 0; ; ) {
    const now = springs.map((spring) => eased(spring, at));
    const [own, ...others] = now;
    const over = Math.max(...cuts.map((cut, index) => cut.over + (others[index]?.x ?? 0)));
    drawn.push({
      at,
      transform: `translateY(${(own?.x ?? 0).toFixed(3)}px)`,
      ...(cuts.length > 0 && { clipPath: cutBy(over > 0 ? over : -UNCUT_PX) }),
    });
    const bend = Math.max(...now.map(({ x, v }) => RATE * (RATE * Math.abs(x) + 2 * Math.abs(v))));
    if (bend === 0) {
      const ms = at || 1;
      return { ms, frames: drawn.map(({ at: offset, ...frame }) => ({ ...frame, offset: offset / ms })) };
    }
    at += Math.min(STRAIGHT_MS, Math.sqrt((8 * CLOSE_PX) / bend));
  }
}

const drawnBelow = new WeakMap<Element, (row: Element) => number>();

/** How far below its place the transcript row around `node` is drawn right now: what a rect read there is off by. */
export function glideOffset(node: Node | null): number {
  const from = node?.nodeType === 1 ? (node as Element) : node?.parentElement;
  const row = from?.closest('.transcript-virtual-row');
  return (row && drawnBelow.get(row)?.(row)) ?? 0;
}

/** What the browser draws an element by, on its own, from `since` on the glides' clock. */
interface Drawn {
  glide: Glide;
  cuts: readonly Cut[];
  since: number;
  animation: Animation;
}

/** Whether what is drawn already is what is wanted, `ms` after it was told. */
function goesOn(drawn: Drawn, glide: Glide, cuts: readonly Cut[], ms: number): boolean {
  const same = (told: Glide, wanted: Glide): boolean => {
    const { x, v } = apart(eased(told, ms), wanted);
    return Math.abs(x) < CLOSE_PX && Math.abs(v) < CLOSE_PX / GLIDE_MS;
  };
  return (
    same(drawn.glide, glide) &&
    drawn.cuts.length === cuts.length &&
    cuts.every((cut, index) => {
      const told = drawn.cuts[index];
      return told !== undefined && Math.abs(told.over - cut.over) < CLOSE_PX && same(told.glide, cut.glide);
    })
  );
}

interface RowPlace {
  row: HTMLElement;
  /** Where its box and what it shows first begin, under the top of the view, wherever it is drawn. */
  top: number;
  shows: number;
  /** Nothing is drawn over its box: the working band. */
  band: boolean;
  /** Room alone, between two turns: it is drawn over nothing. */
  gap: boolean;
  /** The last call it shows. */
  item: { element: Element; top: number } | null;
  /** Where what it says is first seen (`textInView`). */
  text: { element: Element; top: number } | null;
}

/** The body of a message, or all of one without words, or what any other row of a chat has under its head (`AgentChatRow`);
 *  or the first of its blocks that begins in the view where that begins over it, and the same within a block that reaches
 *  into the view alone. What changes over that (the day over a message, a chat's name, a picture that is gone) moves the
 *  row's top and nothing that is seen.
 *  Read from the end, where the view is: a long reply costs what shows of it. */
function textInView(row: HTMLElement, message: boolean, from: number): RowPlace['text'] {
  const body = (message && row.querySelector('.message-body')) || row.querySelector('.mx-chat-line, .message');
  if (!body) return null;
  let text = { element: body, top: body.getBoundingClientRect().top - from };
  while (text.top < 0 && !text.element.matches(RUNS_ON)) {
    let seen: typeof text | null = null;
    for (let block = text.element.lastElementChild; block; block = block.previousElementSibling) {
      const box = block.getBoundingClientRect();
      if (box.height === 0) continue;
      const top = box.top - from;
      if (top >= 0 || !seen) seen = { element: block, top };
      if (top < 0) break;
    }
    if (!seen) break;
    text = seen;
  }
  return text;
}

function placeOf(row: HTMLElement, viewTop: number): RowPlace | null {
  const content = row.firstElementChild as HTMLElement | null;
  if (!content) return null;
  const own = content.getBoundingClientRect();
  // A row that draws nothing moves unseen, and what comes over it does not go with it.
  if (own.height === 0) return null;
  const from = viewTop + glideOffset(row);
  const top = own.top - from;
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
    gap: tag === 'TurnGap',
    item: element && call && call.height > 0 ? { element, top: call.top - from } : null,
    text: textInView(row, tag === 'AssistantPart' || tag === 'UserMessage', from),
  };
}

/** The rows of a followed transcript glide to their places. The end pin puts them there at once, and each row in view is
 *  drawn where it stood, easing from there: what moved together glides together, and what stood still (the working band, a
 *  row whose own step came over it) stands. Only the picture lags. The offsets, the heights and the scroll are the ones
 *  the pin wrote, and what reads a row's place on the page reads it through `still`, or less `glideOffset`.
 *
 *  The browser is told a glide once, as a pin changes it, and draws it without the page. What a row reaches over cuts it in
 *  that one's place, which a cut that moves with the row cannot show without the page: the row goes with what is under it,
 *  its cut standing in it, and its content goes by the rest of the glide. */
export function useEndGlide(viewport: RefObject<HTMLElement | null>, spacer: RefObject<HTMLElement | null>) {
  const glide = useMemo(() => {
    /** The rows' glides, as they stood `at` on the clock of what the browser draws. */
    const gliding = new Map<HTMLElement, Glide>();
    let at = 0;
    const layers = new Map<Element, Drawn>();
    /** `still` has every row at its place. */
    let stilled = false;
    /** The rows in view as last pinned, the last one first. */
    let places: readonly RowPlace[] = [];
    /** The rows still stand there: what the next pin moves may glide. */
    let known = false;
    let size = '';
    /** The last pin was made behind the entry's cover: nobody saw the rows where it left them. */
    let unshown = true;
    let frame: { view: Window; id: number } | null = null;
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

    /** All of them start at one time. */
    const clock = (): number =>
      stilled || layers.size === 0
        ? at
        : Math.max(...[...layers.values()].map(({ animation }) => Number(animation.currentTime ?? 0)));
    const below = (row: Element): number => {
      const glide = !stilled && gliding.get(row as HTMLElement);
      return glide ? eased(glide, clock() - at).x : 0;
    };
    const ease = () => {
      const now = clock();
      for (const [row, glide] of gliding) {
        easeGlide(glide, now - at);
        if (glide.x === 0) gliding.delete(row);
      }
      at = now;
      // One that has ended stands at its end, whatever time goes by: what comes next does not begin on its clock.
      for (const [element, { animation }] of layers)
        if (animation.playState === 'finished') {
          layers.delete(element);
          animation.cancel();
        }
    };

    /** The rows cut where they stand, by the `clip-path` each has. */
    const cut = new Map<HTMLElement, string>();
    /** Has the browser draw every row as its glide has it, cut where it would reach over what stands under it: no cut
     *  outlasts the glides. What is not in `places`, out of view or off the page, has nothing left to show. */
    const draw = () => {
      if (stilled) return;
      const wanted = new Map<Element, Pick<Drawn, 'glide' | 'cuts'>>();
      const clips = new Map<HTMLElement, string>();
      const want = (element: Element | null, glide: Glide, cuts: readonly Cut[] = []) => {
        if (element && (cuts.length > 0 || !rests(glide))) wanted.set(element, { glide: { ...glide }, cuts });
      };
      const near = new Set(places.map(({ row }) => row));
      for (const row of gliding.keys()) {
        if (near.has(row)) drawnBelow.set(row, below);
        else gliding.delete(row);
      }
      const under: { edge: number; glide: Glide }[] = [];
      let foot = Number.POSITIVE_INFINITY;
      for (const { row, top, shows, band, gap } of gliding.size > 0 ? places : []) {
        const glide = gliding.get(row) ?? STILL;
        const cuts = under
          .map((other) => ({ over: foot - other.edge, glide: apart(glide, other.glide) }))
          .filter(reaches);
        const within = cuts[0]?.glide ?? STILL;
        const inOne = cuts.every((other) => rests(apart(other.glide, within)));
        if (inOne && (rests(within) || !row.matches(CUTS_ITSELF))) {
          want(row, rests(within) ? glide : apart(glide, within));
          want(row.firstElementChild, within);
          if (cuts.length > 0) clips.set(row, cutBy(Math.max(...cuts.map(({ over }) => over))));
        } else want(row, glide, cuts);
        if (!gap) under.push({ edge: band ? top : shows, glide });
        foot = top;
      }

      const before = [...layers.values()];
      if (before.length === 0) at = 0;
      let start: Animation['startTime'] | undefined;
      /** When all of them start. The browser starts the first ones as it first draws them; what joins or changes them
       *  before it has told when starts them now. */
      const started = () => {
        if (start !== undefined) return start;
        const first = before[0]?.animation;
        start = first?.startTime ?? null;
        if (first && start === null) {
          start = first.timeline?.currentTime ?? null;
          for (const { animation } of before) animation.startTime = start;
        }
        return start;
      };
      for (const [element, { glide, cuts }] of wanted) {
        const had = layers.get(element);
        if (had && goesOn(had, glide, cuts, at - had.since)) continue;
        const from = started();
        const { ms, frames } = glideFrames(glide, cuts);
        const timing = { delay: at, duration: ms, fill: 'backwards' } as const;
        let animation = had?.animation;
        if (animation) {
          const effect = animation.effect as KeyframeEffect;
          effect.setKeyframes(frames);
          effect.updateTiming(timing);
        } else {
          animation = element.animate(frames, timing);
          if (from !== null) animation.startTime = from;
          animation.onfinish = settle;
        }
        layers.set(element, { glide, cuts, since: at, animation });
      }
      for (const [element, { animation }] of layers)
        if (!wanted.has(element)) {
          layers.delete(element);
          animation.cancel();
        }
      for (const row of cut.keys())
        if (!clips.has(row)) {
          cut.delete(row);
          row.style.removeProperty('clip-path');
        }
      for (const [row, clip] of clips) {
        if (cut.get(row) !== clip) row.style.clipPath = clip;
        cut.set(row, clip);
      }
    };
    const settle = () => {
      ease();
      draw();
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
      gliding.clear();
      moved.clear();
      unseen.clear();
      for (const { animation } of layers.values()) animation.cancel();
      layers.clear();
      for (const row of cut.keys()) row.style.removeProperty('clip-path');
      cut.clear();
      at = 0;
    };
    /** What was done before this frame began has been painted. */
    const step = (now: number) => {
      frame = null;
      for (const [row, moves] of moved) {
        const left = moves.filter((own) => own.at >= now);
        if (left.length > 0) moved.set(row, left);
        else moved.delete(row);
      }
      for (const [row, came] of unseen) if (came < now) unseen.delete(row);
      schedule();
    };
    const schedule = () => {
      const view = viewport.current?.ownerDocument.defaultView;
      if (frame || moved.size + unseen.size === 0 || !view) return;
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
      ease();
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
      if (resized || covered || lifted || element.ownerDocument.hidden || !element.animate || reducedMotion()) {
        land();
        return;
      }
      // A call that comes in over one shown already takes its room at once, from what stands over it: gliding, it would
      // first push that one down.
      let atOnce = 0;
      let up = 0;
      for (const { row, shows, item, gap } of now) {
        const before = was.get(row);
        if (!before && was.size > 0) unseen.set(row, view.performance.now());
        if (!before || unseen.has(row)) continue;
        const { text } = before;
        const seen = text && row.contains(text.element) ? text.element.getBoundingClientRect() : undefined;
        // A gap goes with the row under it: what that gives up of its head is nothing the gap shows.
        if (!gap) up = text && seen?.height ? text.top - (seen.top - box.top - glideOffset(row)) : before.shows - shows;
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
      if (gliding.size + layers.size + cut.size === 0) {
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
        else gliding.delete(row);
      }
      draw();
      schedule();
    };

    /** Runs `read` with every row drawn at its place. */
    const still = <T>(read: () => T): T => {
      if (stilled || layers.size === 0) return read();
      ease();
      const drawn = [...layers].map(([element, { animation }]) => ({ element, animation, start: animation.startTime }));
      stilled = true;
      for (const { animation } of drawn) animation.cancel();
      try {
        return read();
      } finally {
        stilled = false;
        for (const { element, animation, start } of drawn) {
          if (layers.get(element)?.animation !== animation) continue;
          if (start === null) animation.play();
          else animation.startTime = start;
        }
        draw();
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
        if (gliding.size === 0) return;
        settle();
        const top = places.at(-1)?.row;
        const glide = top?.isConnected && gliding.get(top);
        const box = glide && viewport.current?.getBoundingClientRect();
        if (!glide || !box) return;
        const above = [...rowsOver(top)];
        if (above.length === 0) return;
        // The reader may have scrolled since the pin: the rows are drawn by places all read under one scroll.
        places = [...rowsOver(spacer.current?.lastElementChild)].flatMap((row) => placeOf(row, box.top) ?? []);
        for (const row of above) gliding.set(row, { ...glide });
        draw();
      },
    };
  }, [spacer, viewport]);
  useLayoutEffect(() => {
    const reduced = window.matchMedia?.('(prefers-reduced-motion: reduce)');
    const end = () => {
      if (document.hidden || reducedMotion()) glide.land();
    };
    document.addEventListener('visibilitychange', end);
    reduced?.addEventListener?.('change', end);
    return () => {
      document.removeEventListener('visibilitychange', end);
      reduced?.removeEventListener?.('change', end);
      glide.land();
    };
  }, [glide]);
  return glide;
}

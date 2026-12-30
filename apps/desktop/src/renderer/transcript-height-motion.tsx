import {
  cloneElement,
  Component,
  type ContextType,
  createContext,
  createRef,
  type ReactElement,
  type ReactNode,
  type Ref,
  type RefObject,
} from 'react';
import { announceDisclosureToggle } from './transcript-disclosure-toggle';
import { ceilRowHeight, footerSlot, laidOutLength, roundToDevicePixel } from './transcript-list-geometry';

/** One box's step in a frame, as the list holding it is told. */
export interface HeightMotionStep {
  box: HTMLElement;
  /** The height written this frame (the content's own once landed). */
  height: number;
  /** The height the box had when `target` was read, before this frame's write. */
  before: number;
  /** The height the box lands at, as read this frame. */
  target: number;
  /** The motion's end is a set height (a collapse), not the content's: what moves inside it does not count. */
  fixed: boolean;
  landed: boolean;
}

/** The list a seat sits in. After each frame's heights are written it is told how each moved box stands, so the rows
 *  holding them are known at the height they paint in that same frame and at the height they land at. */
export interface HeightMotionHost {
  frame(steps: readonly HeightMotionStep[]): void;
  /** `box` stops moving before landing (its seat left, or the change it eased was laid out only to be measured). */
  drop(box: HTMLElement): void;
  /** The row a seat mounted now in `box` comes into: one already shown, one that has just arrived live, or neither (a
   *  row drawn from history, a virtualized row mounted again, a transcript opened again). */
  rowOf(box: HTMLElement): 'shown' | 'arrived' | null;
  /** Whether a change of `box`, `shuts` where it eases to a set height, lands at once for where its row stands, at the
   *  start and on every frame. */
  landsAtOnce(box: HTMLElement, shuts: boolean): boolean;
  /** `box` is about to shut. True where the list holds it (`holdHeight`). */
  shuts(box: HTMLElement): boolean;
  /** Whether `box` is a row that the line the reader has just pressed opens or shuts, one of several (`stackedHeights`). */
  stacks(box: HTMLElement): boolean;
  /** The height `row` was last painted at; undefined for one not painted yet. */
  paintedHeight(row: Element): number | undefined;
  /** Whether `row` has been painted since it was mounted: not where an earlier commit of this frame mounted it. */
  hasPainted(row: Element): boolean;
  /** What the rows that leave the list's end in this commit, the working band aside, took there. */
  endLeft(): number;
  /** The step over the content of `row` changed by `by` px at once. */
  stepped(row: HTMLElement, by: number): void;
  /** `row` is about to give up room it kept under its content: the list keeps it under its last row, so that the rows over
   *  this one stay where they are. Returns what is told as `row` has given it up. */
  keepRoom(row: HTMLElement): (() => void) | undefined;
}

export const HeightMotionHostContext = createContext<HeightMotionHost | null>(null);

const READER_INPUT = ['pointerdown', 'pointerup', 'click', 'keydown', 'keyup'] as const;
/** The target of the reader's input, until the task that input came in has run (with the updates it set off). */
let readerInput: Node | null = null;
/** Per window, while it has mounted seats: how many, and the listener noting the reader's input. */
const watchedViews = new WeakMap<Window, { seats: number; note: (event: Event) => void }>();
/** Boxes whose running motion the reader set off. */
const readerMoved = new WeakSet<HTMLElement>();

function watchReaderInput(view: Window): void {
  const watched = watchedViews.get(view);
  if (watched) {
    watched.seats += 1;
    return;
  }
  const note = (event: Event) => {
    const target = event.target as Node | null;
    readerInput = target;
    view.setTimeout(() => {
      if (readerInput === target) readerInput = null;
    }, 0);
  };
  watchedViews.set(view, { seats: 1, note });
  for (const type of READER_INPUT) view.addEventListener(type, note, true);
}

function unwatchReaderInput(view: Window): void {
  const watched = watchedViews.get(view);
  if (!watched) return;
  watched.seats -= 1;
  if (watched.seats > 0) return;
  watchedViews.delete(view);
  for (const type of READER_INPUT) view.removeEventListener(type, watched.note, true);
}

/** Whether the reader's input set off `box`'s change: it came in the row holding the box. */
function setOffByReader(box: HTMLElement): boolean {
  const input = readerInput;
  if (!input) return false;
  const row = box.closest('.transcript-virtual-row') ?? box.ownerDocument.documentElement;
  return row.contains(input);
}

/** The row-height motion ("height only"), on the composer island slot's clock and curve (composer-island-layout.ts
 *  SLOT_MOTION): rows the dock pushes or pulls move in step with it, and the curve takes no large first step. */
export const HEIGHT_MOTION_MS = 200;
export const HEIGHT_MOTION_EASING = 'cubic-bezier(0.2, 0, 0, 1)';
/** The most of its time a motion runs in one frame: after a late one the rows go on from where they were drawn. The frame it
 *  begins in is a late one, with all that opens to lay out: the next is taken for one of 60 a second. */
const FRAME_STEP_MS = 40;
const FIRST_STEP_MS = 1000 / 60;
const ease = cubicBezier(0.2, 0, 0, 1);

/** The progress a CSS `cubic-bezier(x1, y1, x2, y2)` timing function gives at `x` of its clock. */
function cubicBezier(x1: number, y1: number, x2: number, y2: number): (x: number) => number {
  const cx = 3 * x1;
  const bx = 3 * (x2 - x1) - cx;
  const ax = 1 - cx - bx;
  const cy = 3 * y1;
  const by = 3 * (y2 - y1) - cy;
  const ay = 1 - cy - by;
  const sampleX = (t: number) => ((ax * t + bx) * t + cx) * t;
  const sampleY = (t: number) => ((ay * t + by) * t + cy) * t;
  const slopeX = (t: number) => (3 * ax * t + 2 * bx) * t + cx;
  return (x) => {
    if (x <= 0) return 0;
    if (x >= 1) return 1;
    let t = x;
    for (let round = 0; round < 8; round += 1) {
      const off = sampleX(t) - x;
      if (Math.abs(off) < 1e-7) return sampleY(t);
      const slope = slopeX(t);
      if (Math.abs(slope) < 1e-7) break;
      t -= off / slope;
    }
    let low = 0;
    let high = 1;
    t = x;
    while (high - low > 1e-7) {
      const value = sampleX(t);
      if (Math.abs(value - x) < 1e-7) break;
      if (value < x) low = t;
      else high = t;
      t = (low + high) / 2;
    }
    return sampleY(t);
  };
}

interface Motion {
  box: HTMLElement;
  content: HTMLElement;
  from: number;
  /** null: the height the content takes, read each frame, so content that changes meanwhile is where it lands. */
  to: number | null;
  /** The height last written to the box. */
  shown: number;
  /** The height of the row's end line, as `from` counts it (`takeEndLine`). */
  endLine: number;
  /** The time it has run; undefined until its first frame, which draws it as it began. Those begun since the last frame run
   *  on one clock, however long the page took to be laid out between them: a row that shuts as another opens in its place
   *  gives up on each frame what that one takes. */
  elapsed: number | undefined;
  host: HeightMotionHost | null;
  /** Keeps the end height on the box: a collapse whose owner then takes the content away. */
  hold: boolean;
  /** The clock stands: the list says how tall the box is (`holdHeight`). */
  held: boolean;
  /** One of the rows a line opens or shuts together (`stackedHeights`). */
  stacked: boolean;
  /** How open a body stands that a header opens and shuts. */
  open: Openness | null;
  onLand?: () => void;
}

/** From 0, shut, to 1, open: its ink, and how far the arrow of its header has turned. */
interface Openness {
  from: number;
  to: number;
  shown: number;
  arrow: SVGElement | null;
}

const MOTION_MARK = 'data-disclosure-animating';
/** On every seat's box: a seat mounting inside another that is new or moving comes with it. */
const SEAT_MARK = 'data-height-seat';
/** On the box of a seat holding a turn's end cards. */
const TURN_END_MARK = 'data-turn-end-seat';
/** Boxes of seats whose mount has been handled: a seat whose ancestor seat is not here yet mounts with it. */
const placedSeats = new WeakSet<Element>();
const motions = new Map<HTMLElement, Motion>();
let scheduled: { view: Window; id: number } | null = null;
let steppedAt = 0;

function reducedMotion(view: Window): boolean {
  return view.matchMedia?.('(prefers-reduced-motion: reduce)')?.matches === true;
}

/** Draws how open the body of `motion` stands with `share` of its way behind it. */
function drawOpen({ box, open }: Motion, share: number): void {
  if (!open) return;
  open.shown = open.from + (open.to - open.from) * share;
  box.style.opacity = String(open.shown);
  if (open.arrow) open.arrow.style.transform = `rotate(${90 * open.shown}deg)`;
}

/** At rest the arrow stands as its header's own styles have it. */
function restArrow(motion: Motion | undefined): void {
  motion?.open?.arrow?.style.removeProperty('transform');
}

/** How open `box` is drawn: one that is shut keeps its ink at nothing until its owner takes it away. */
const opennessOf = (box: HTMLElement): number =>
  motions.get(box)?.open?.shown ?? (box.style.opacity === '' ? 1 : Number(box.style.opacity));

function release(box: HTMLElement, hold: number | null): void {
  if (hold === null) {
    box.style.removeProperty('height');
    box.style.removeProperty('opacity');
    box.removeAttribute(MOTION_MARK);
    if (!box.style.cssText) box.removeAttribute('style');
    return;
  }
  box.style.height = `${hold}px`;
  box.setAttribute(MOTION_MARK, 'held');
}

/** Stops the clock of the collapse under way in `box` and cuts it down to `height`, never up; `null` lets it ease on from
 *  where it stands. Returns the height it had, undefined once nothing eases there. */
export function holdHeight(box: HTMLElement, height: number | null): number | undefined {
  const motion = motions.get(box);
  if (!motion || motion.to === null) return undefined;
  const { shown, open } = motion;
  motion.held = height !== null;
  const view = box.ownerDocument.defaultView;
  if (height === null && view && reducedMotion(view)) motion.elapsed = Number.POSITIVE_INFINITY;
  if (height === null || height >= shown) return shown;
  if (open) {
    open.from = open.shown * (height / shown);
    drawOpen(motion, 0);
  }
  motion.from = height;
  motion.shown = height;
  box.style.height = `${laidOutLength(height)}px`;
  growMotions(box, height - shown);
  return shown;
}

function schedule(view: Window): void {
  if (scheduled) return;
  scheduled = { view, id: view.requestAnimationFrame(step) };
}

/** The moving boxes `box` stands in, within its transcript row, nearest first. */
function motionsAround(box: HTMLElement): HTMLElement[] {
  const around: HTMLElement[] = [];
  for (let node = box; !node.classList.contains('transcript-virtual-row') && node.parentElement; ) {
    node = node.parentElement;
    if (motions.has(node)) around.push(node);
  }
  return around;
}

/** `box` and the moving boxes around it are `by` px taller at once, and ease on from there as they did. */
function growMotions(box: HTMLElement, by: number): void {
  for (const moving of [box, ...motionsAround(box)]) {
    const motion = motions.get(moving);
    if (!motion || motion.to !== null) continue;
    motion.from = Math.max(0, motion.from + by);
    motion.shown = Math.max(0, motion.shown + by);
    moving.style.height = `${laidOutLength(motion.shown)}px`;
  }
}

/** One motion's part in a frame: the height it lands at, and how much of its way is behind it. */
interface Due {
  motion: Motion;
  target: number;
  share: number;
}

/** What a height eased from `from` to `target` stands at with `share` of its way behind it: a whole number of device pixels
 *  short of where it lands. The scroll offset that follows it moves by whole ones, so what stands under the box keeps its
 *  place on every frame, the landing one too. Rounding never takes it past where it started: it would first move away from
 *  where it lands. */
function easedHeight(from: number, target: number, share: number): number {
  const at = target - roundToDevicePixel((target - from) * (1 - share));
  return target < from ? Math.min(from, at) : Math.max(from, at);
}

/** The heights of the rows a line opens or shuts together: those that stand one right under another are one box, which
 *  opens from its top down and shuts from its foot up, each row whole over the next. */
function stackedHeights(dues: readonly Due[]): Map<Motion, number> {
  const byBox = new Map(dues.map((due) => [due.motion.box as Element, due]));
  const heights = new Map<Motion, number>();
  const goesWith = (box: Element | null, { motion }: Due): Due | undefined => {
    const other = box && byBox.get(box);
    const together =
      other && other.motion.elapsed === motion.elapsed && (other.motion.to === null) === (motion.to === null);
    return together ? other : undefined;
  };
  for (const first of dues) {
    if (goesWith(first.motion.box.previousElementSibling, first)) continue;
    const stack = [first];
    for (let next: Due | undefined = first; next; ) {
      next = goesWith(next.motion.box.nextElementSibling, next);
      if (next) stack.push(next);
    }
    const sum = (of: (due: Due) => number) => stack.reduce((total, due) => total + of(due), 0);
    let left = easedHeight(
      sum(({ motion }) => motion.from),
      sum(({ target }) => target),
      first.share
    );
    for (const { motion, target } of stack) {
      const whole = motion.to === null ? target : motion.from;
      const shown = Math.max(0, whole - roundToDevicePixel(Math.max(0, whole - left)));
      heights.set(motion, shown);
      left = Math.max(0, left - whole);
    }
  }
  return heights;
}

function step(now: number): void {
  scheduled = null;
  const passed = Math.min(FRAME_STEP_MS, Math.max(0, now - steppedAt));
  steppedAt = now;
  // Every target is read before any height is written: one layout for the reads, one for the list after the writes.
  const due = [...motions.values()].map((motion) => ({
    motion,
    target: motion.to ?? motion.content.getBoundingClientRect().height,
    atOnce: motion.box.isConnected && motion.host?.landsAtOnce(motion.box, motion.to !== null) === true,
  }));
  // By the list's own frame call: a host derived for a turn's end is the same list.
  const moved = new Map<HeightMotionHost['frame'], HeightMotionStep[]>();
  const landed: Motion[] = [];
  let view: Window | null = null;
  // What a box moving inside another has just grown by is written before the outer one's height, and passed on to it whole:
  // held back by the outer one's own motion, it would push down what stands under the inner box.
  const passedOn = new Map<HTMLElement, number>();
  const nested = due.map((entry) => ({ ...entry, around: motionsAround(entry.motion.box) }));
  nested.sort((a, b) => b.around.length - a.around.length);
  const shareOf = ({ held, elapsed = 0 }: Motion) => (held ? 1 : ease(Math.min(1, elapsed / HEIGHT_MOTION_MS)));
  const takeGrown = (entry: { motion: Motion; target: number }) => {
    const grown = entry.motion.to === null ? (passedOn.get(entry.motion.box) ?? 0) : 0;
    entry.target += grown;
    entry.motion.from += grown;
  };
  /** Read once what moves inside the rows has passed on what it grew by. */
  let stacked: Map<Motion, number> | undefined;
  for (const { motion } of nested) {
    const ran = motion.elapsed === 0 ? Math.min(passed, FIRST_STEP_MS) : passed;
    motion.elapsed = motion.elapsed === undefined ? 0 : motion.elapsed + ran;
  }
  for (const entry of nested) {
    const { motion, atOnce, around } = entry;
    const { box } = motion;
    if (around.length > 0) takeGrown(entry);
    else if (!stacked) {
      const rows = nested.filter((other) => other.around.length === 0);
      rows.forEach(takeGrown);
      stacked = stackedHeights(
        rows
          .filter((row) => row.motion.stacked && !row.motion.held && !row.atOnce && row.motion.box.isConnected)
          .map((row) => ({ motion: row.motion, target: row.target, share: shareOf(row.motion) }))
      );
    }
    if (!box.isConnected) {
      motions.delete(box);
      restArrow(motion);
      motion.host?.drop(box);
      continue;
    }
    const { target } = entry;
    if (motion.held && motion.from >= 0.5 && !atOnce) {
      motion.elapsed = 0;
      view = box.ownerDocument.defaultView;
      continue;
    }
    const before = motion.shown;
    const share = shareOf(motion);
    const done = share >= 1 || atOnce;
    drawOpen(motion, done ? 1 : share);
    if (done) {
      motions.delete(box);
      readerMoved.delete(box);
      restArrow(motion);
      release(box, motion.hold ? target : null);
      motion.shown = target;
      landed.push(motion);
    } else {
      motion.shown = stacked?.get(motion) ?? easedHeight(motion.from, target, share);
      box.style.height = `${laidOutLength(motion.shown)}px`;
      view = box.ownerDocument.defaultView;
    }
    const outer = around[0];
    if (outer) passedOn.set(outer, (passedOn.get(outer) ?? 0) + motion.shown - before);
    if (motion.host) {
      const step = { box, height: motion.shown, before, target, fixed: motion.to !== null, landed: done };
      const steps = moved.get(motion.host.frame);
      if (steps) steps.push(step);
      else moved.set(motion.host.frame, [step]);
    }
  }
  for (const [frame, steps] of moved) frame(steps);
  for (const motion of landed) motion.onLand?.();
  if (motions.size > 0) {
    const next = view ?? [...motions.values()][0]?.box.ownerDocument.defaultView;
    if (next) schedule(next);
  }
}

/** Eases `box` from `from` px to `to` px (null: the height `content` takes) on the approved clock, starting from the
 *  height painted now. A box already moving is taken over where it is. Reduced motion, a box with nowhere to move, or a
 *  page with no frame clock lands at once. */
export function easeHeight(
  box: HTMLElement,
  content: HTMLElement,
  {
    from,
    to = null,
    hold = false,
    host = null,
    instant = false,
    held = false,
    stacked = false,
    open = null,
    endLine = motions.get(box)?.endLine ?? footerSlot(box),
    laidOut,
    onLand,
  }: {
    from: number;
    to?: number | null;
    hold?: boolean;
    host?: HeightMotionHost | null;
    instant?: boolean;
    /** The list says how tall it is (`holdHeight`), which moves nothing under reduced motion either. */
    held?: boolean;
    /** One of the rows a line opens or shuts together (`stackedHeights`). */
    stacked?: boolean;
    /** What of the body stands open now and in the end, and the arrow that turns with it. */
    open?: Omit<Openness, 'shown'> | null;
    /** The end line `from` was painted with, where another has come since. */
    endLine?: number;
    /** The height `content` takes, where it has been read already. */
    laidOut?: number;
    onLand?: () => void;
  }
): void {
  const view = box.ownerDocument.defaultView;
  // Held first, so the read below lays the page out with the row still at the height it painted.
  box.style.height = `${from}px`;
  const target = to ?? laidOut ?? content.getBoundingClientRect().height;
  // The motion taken over lets go of its arrow: the one that takes its place may turn none.
  restArrow(motions.get(box));
  const motion: Motion = {
    box,
    content,
    from,
    to,
    shown: from,
    endLine,
    elapsed: undefined,
    host,
    hold,
    held,
    stacked,
    open: open && { ...open, shown: open.from },
    onLand,
  };
  if (
    instant ||
    !view ||
    typeof view.requestAnimationFrame !== 'function' ||
    (reducedMotion(view) && !held) ||
    Math.abs(target - from) < 0.5
  ) {
    motions.delete(box);
    readerMoved.delete(box);
    drawOpen(motion, 1);
    restArrow(motion);
    release(box, hold ? target : null);
    host?.frame([{ box, height: target, before: from, target, fixed: to !== null, landed: true }]);
    onLand?.();
    return;
  }
  box.setAttribute(MOTION_MARK, 'true');
  motions.set(box, motion);
  drawOpen(motion, 0);
  schedule(view);
}
/** Drops `box`'s motion (its seat is leaving, or its change is only being measured), leaving no frame queued once
 *  nothing moves. */
export function stopHeight(box: HTMLElement): void {
  const motion = motions.get(box);
  if (!motion) return;
  motions.delete(box);
  readerMoved.delete(box);
  restArrow(motion);
  motion.host?.drop(box);
  if (motions.size > 0 || !scheduled) return;
  scheduled.view.cancelAnimationFrame(scheduled.id);
  scheduled = null;
}

/** Immediately settles any running motions belonging to `host` whose row now lands at once
 *  (e.g. a retained transcript being re-entered behind the reveal cover). */
export function landHostMotions(host: HeightMotionHost): void {
  const due: { motion: Motion; target: number }[] = [];
  for (const motion of motions.values()) {
    if (motion.host !== host) continue;
    if (!motion.box.isConnected) {
      restArrow(motion);
      motions.delete(motion.box);
      readerMoved.delete(motion.box);
      host.drop(motion.box);
      continue;
    }
    if (!host.landsAtOnce(motion.box, motion.to !== null)) continue;
    due.push({ motion, target: motion.to ?? motion.content.getBoundingClientRect().height });
  }
  if (due.length === 0) return;
  const steps: HeightMotionStep[] = [];
  for (const { motion, target } of due) {
    const before = motion.shown;
    motions.delete(motion.box);
    readerMoved.delete(motion.box);
    drawOpen(motion, 1);
    restArrow(motion);
    release(motion.box, motion.hold ? target : null);
    motion.shown = target;
    steps.push({ box: motion.box, height: target, before, target, fixed: motion.to !== null, landed: true });
  }
  host.frame(steps);
  for (const { motion } of due) motion.onLand?.();
  if (motions.size === 0 && scheduled) {
    scheduled.view.cancelAnimationFrame(scheduled.id);
    scheduled = null;
  }
}

/** The room a row's box arrives with, beside the working band's (`initialHeight`): what the row before it gave up to it
 *  in the same commit (`FootHandover`). */
const roomHanded = new WeakMap<Element, number>();

export interface FootHandoverProps {
  /** An element of the row giving. */
  within: RefObject<HTMLElement | null>;
  /** The key of the row taking over what stood at this one's foot; undefined while none does. */
  to: string | undefined;
}

/** In a transcript row whose foot (a chat run's time) goes to the run's next row as that one arrives: the height this
 *  row's box loses by it in that commit is what the arriving row's starts from, so nothing above them moves. */
export class FootHandover extends Component<FootHandoverProps> {
  static override contextType = HeightMotionHostContext;
  declare context: ContextType<typeof HeightMotionHostContext>;

  private row(): HTMLElement | null {
    return this.props.within.current?.closest<HTMLElement>('.transcript-virtual-row') ?? null;
  }

  override getSnapshotBeforeUpdate(previous: FootHandoverProps): number | null {
    if (previous.to !== undefined || this.props.to === undefined) return null;
    return this.row()?.getBoundingClientRect().height ?? null;
  }

  override componentDidUpdate(_previous: FootHandoverProps, _state: unknown, painted: number | null): void {
    const row = this.row();
    const content = row?.firstElementChild as HTMLElement | null | undefined;
    if (painted === null || !row || !content) return;
    const gives = painted > content.getBoundingClientRect().height;
    const motion = motions.get(row);
    if (!gives && !motion) return;
    // A row still easing in goes on from the height it painted: read against its new, lower landing height from where it
    // began, it would drop.
    const instant = gives || this.context?.landsAtOnce(row, false);
    easeHeight(row, content, { from: painted, host: this.context, instant, onLand: motion?.onLand });
    if (!gives) return;
    const taker = [...(row.parentElement?.children ?? [])].find(
      (other) => (other as HTMLElement).dataset.timelineKey === this.props.to
    );
    if (taker) roomHanded.set(taker, painted - row.getBoundingClientRect().height);
  }

  override render(): ReactNode {
    return null;
  }
}

/** A size an observer tells is cut to a coarser fraction than the one read from layout: less apart than this, they are one. */
const TOLD_FRACTION = 1 / 32;

/** The transcript row over `row`. */
function rowOver(row: HTMLElement): HTMLElement | null {
  const above = row.previousElementSibling as HTMLElement | null;
  return above?.dataset.timelineKey === undefined ? null : above;
}

/** What `row` takes beyond what was last painted of it, `box` the box of it that is read, and whether it was painted. */
function takenBy(row: HTMLElement, box: Element, host: HeightMotionHost): { taken: number; painted: boolean } {
  const { height } = box.getBoundingClientRect();
  const painted = host.paintedHeight(box);
  const above = rowOver(row);
  // A gap come over it stands in the place of its own step: the row itself is as tall.
  const steps = painted && above && !host.hasPainted(above) && above.querySelector('.transcript-turn-gap');
  const gained = steps ? Math.max(0, height - painted) : height - (painted ?? 0);
  return {
    taken: Math.sign(gained) * ceilRowHeight(Math.abs(gained) - TOLD_FRACTION),
    painted: Boolean(painted),
  };
}

/** What the end line that came under `row` while it still eases takes: the box, cut short of it, is that much taller at once,
 *  and the text under way eases on as it did. */
function takeEndLine(row: HTMLElement): number {
  const motion = motions.get(row);
  if (!motion || motion.to !== null) return 0;
  const endLine = footerSlot(row);
  const came = endLine - motion.endLine;
  if (came < 0.5) return 0;
  motion.endLine = endLine;
  motion.from += came;
  motion.shown += came;
  row.style.height = `${laidOutLength(motion.shown)}px`;
  return ceilRowHeight(came - TOLD_FRACTION);
}

/** What the last reply gives up over `row`, a report or a divider that came after it, as its end line gets shorter (the next
 *  turn begins): every row over it would drop by it. */
function givenUpOver(row: HTMLElement, host: HeightMotionHost): number {
  for (let over: HTMLElement | null = row; over; over = rowOver(over)) {
    if (over.querySelector(':scope > [data-tag="UserMessage"]')) return 0;
    if (over.querySelector('.response-footer')) return over === row ? 0 : Math.max(0, -takenBy(over, over, host).taken);
  }
  return 0;
}

/** What the rows above `box`, the transcript row that ends the list, take beyond what was last painted, in whole device
 *  pixels as the list counts them: each row new in this commit, and the change of the first one that was there, less what
 *  the rows that left the end took and what the last reply gives up. What a row over that one takes leaves it where it
 *  stood. */
function takenAbove(box: HTMLElement, host: HeightMotionHost): number {
  let taken = -host.endLeft();
  for (let row = rowOver(box); row; row = rowOver(row)) {
    // A floor its row stands on past this change (transcript-list-streaming-floors.ts) is part of the row: the box is what
    // it takes. One let go of with this change gives up the rest itself: what the content gained is read under it.
    const letGo = row.style.minHeight && !row.querySelector('.message.streaming, [data-transcript-pending]');
    const read = takenBy(row, letGo ? (row.firstElementChild ?? row) : row, host);
    taken += read.taken + takeEndLine(row);
    if (read.painted) return taken - givenUpOver(row, host);
  }
  return taken;
}

export interface HeightSeatProps {
  /** The owner's state the content shows: a change eases the seat from the height it painted to the content's. */
  motionKey: unknown;
  /** The row's own step, changed at once and not eased (a turn's gap comes over the row in its place): a seat still easing
   *  goes on from the height it painted less what the content gave up. */
  step?: boolean;
  /** Eases to nothing and stays there with the content still drawn, so the owner takes it away once landed. */
  collapsed?: boolean;
  /** Mounted by a change of a box already shown (a body opened in place): grows from nothing. In a transcript a seat
   *  in a row that has just arrived live does so without being told. One inside another seat that is new or moving
   *  comes with that one instead. */
  appear?: boolean;
  /** A body its header opens and shuts: it fades and the arrow given turns as its height eases, all on the one clock. Null
   *  where the header's arrow stays as it is. */
  arrow?: () => SVGElement | null;
  /** A live row replacing the working band inherits the space already on screen. */
  initialHeight?: number;
  /** A virtual row already has a measuring box and a direct content child. */
  rowContent?: ReactElement<{ ref?: Ref<HTMLDivElement> }>;
  /** Content added under a transcript row's own: mounted into a row already shown it grows from nothing; mounted with
   *  its row it is drawn as it is. */
  arrives?: boolean;
  /** Mounted live, lands at its full height in the commit that mounts it: a prompt sent shows where it rests. A row that
   *  comes to lead lands in the commit that changes it. */
  leads?: boolean;
  /** Nothing is painted over the row in its list. Rows come over it only from history: what its head becomes by them (it
   *  takes its date) it is at once, and its text stays where it is. */
  first?: boolean;
  /** The content is laid out only to be measured, before any paint: the box takes its height at once and no motion
   *  starts. The state kept after it eases from the height painted before the trial. */
  trial?: boolean;
  /** While it shuts, what the row above gains between two paints (a turn's end line, a bubble's time) comes out of the
   *  room it still takes. Mounted with an `initialHeight` or changed, so does what the rows above it take in that commit. */
  yields?: boolean;
  /** Selects the last of the parts the content shows one under another. What comes over the one painted last is there
   *  at once, and only what comes under it eases: eased too, it would push that part down first. */
  lastPart?: string;
  /** The content keeps room under it that is given up with this (`keepRoom`). */
  roomKept?: boolean;
  /** Holds a turn's end cards: a disclosure the reader opens here keeps its reading point. */
  turnEnd?: boolean;
  /** Called once a change has landed (at once under reduced motion). */
  onLanded?: () => void;
  /** The box's classes; default `height-seat`. The box takes no padding, border or margin: its height is the motion. */
  className?: string;
  /** The content's classes; default `height-seat-content`, a formatting root that keeps its children's margins. */
  contentClassName?: string;
  id?: string;
  children?: ReactNode;
}

/** How a row stands as it mounts, before its height is held back. */
interface MountedRow {
  laidOut: number;
  endLine: number;
  landsAtOnce: boolean;
}

/** The rows a press opens, mounted in the commit under way: how each stands, and what eases it from there. */
const rowsOpening: { read: () => MountedRow | null; ease: (stands: MountedRow) => void }[] = [];

/** Eases the rows a press has opened in this commit, once their list has all of them on the page: they are read together
 *  before the first height is written. Read and written one by one, each would lay the page out twice. */
export function easeOpenedRows(): void {
  const rows = rowsOpening.splice(0).map((row) => ({ ...row, stands: row.read() }));
  for (const { ease, stands } of rows) if (stands) ease(stands);
}

/** One in-flow box whose height its owner's state changes ease: the height is read right before the change reaches
 *  the page and eased to the content's own on the approved clock, frame by frame, the list told each frame. */
export class HeightSeat extends Component<HeightSeatProps> {
  static override contextType = HeightMotionHostContext;
  declare context: ContextType<typeof HeightMotionHostContext>;
  private readonly box = createRef<HTMLDivElement>();
  private readonly content = createRef<HTMLDivElement>();
  private readonly bindRow = (content: HTMLDivElement | null) => {
    this.content.current = content;
    this.box.current = content?.parentElement as HTMLDivElement | null;
  };
  private releaseDisclosure?: () => void;
  private readonly landed = () => {
    this.releaseDisclosure?.();
    this.releaseDisclosure = undefined;
    this.props.onLanded?.();
  };
  /** The height painted before a trial began. */
  private beforeTrial: number | null = null;
  /** The content's height before a change of `step` while the seat eases. */
  private beforeStep: number | null = null;
  /** The step over the row's content (`topStep`) before the change being made. */
  private beforeTopStep: number | null = null;
  /** The last part shown before the change being made (`lastPart`), and how far down the content it stood. */
  private beforeLastPart: { part: Element; at: number } | null = null;
  /** The end line painted before the change being made. */
  private beforeEndLine: number | undefined;
  /** The window whose reader input this seat keeps watched. */
  private watchedView: Window | null = null;

  override componentDidMount(): void {
    const box = this.box.current;
    if (!box) return;
    this.watchedView = box.ownerDocument.defaultView;
    if (this.watchedView) watchReaderInput(this.watchedView);
    const appears = this.appears(box);
    placedSeats.add(box);
    if (!appears) return;
    // Mounted by a trial: once kept, it grows from nothing.
    if (this.props.trial) this.beforeTrial = 0;
    else {
      const { initialHeight = 0, yields, leads } = this.props;
      // What the rows above gave up in this commit holds what one of them handed on.
      const from =
        yields && this.context
          ? laidOutLength(Math.max(0, initialHeight - takenAbove(box, this.context)))
          : initialHeight + (roomHanded.get(box) ?? 0);
      roomHanded.delete(box);
      if (this.context?.stacks(box)) {
        rowsOpening.push({ read: () => this.standing(), ease: (stands) => this.ease(from, leads === true, 0, stands) });
      } else this.ease(from, leads === true, 0);
    }
  }

  private standing(): MountedRow | null {
    const box = this.box.current;
    const content = this.content.current;
    if (!box || !content) return null;
    return {
      laidOut: content.getBoundingClientRect().height,
      endLine: footerSlot(box),
      landsAtOnce: this.context?.landsAtOnce(box, false) === true,
    };
  }

  /** Whether this seat, mounting now, grows from nothing: told so, come into a transcript row that arrived live, or
   *  added to a row already shown; and not inside another seat that is new (mounted with it) or, unless told so, moving (it
   *  takes this one in as it goes). */
  private appears(box: HTMLElement): boolean {
    const row = this.context?.rowOf(box) ?? null;
    if (!this.props.appear && row !== 'arrived' && !(this.props.arrives && row === 'shown')) return false;
    for (let node = box.parentElement; node; node = node.parentElement) {
      if (node.hasAttribute(SEAT_MARK) && (!placedSeats.has(node) || (node.style.height && !this.props.appear)))
        return false;
      if (node.classList.contains('transcript-virtual-row')) break;
    }
    return true;
  }

  /** The room a transcript row's content keeps over itself (12-transcript.css); null for any other seat, and for the
   *  band's row, whose room is counted with the rows above it (`yields`). */
  private topStep(): number | null {
    const content = this.content.current;
    const view = content?.ownerDocument.defaultView;
    if (!content || !view || !this.props.rowContent || this.props.yields || this.props.collapsed) return null;
    return Number.parseFloat(view.getComputedStyle(content).paddingTop) || 0;
  }

  private lastPartNow(): { part: Element; at: number } | null {
    const { lastPart } = this.props;
    const content = this.content.current;
    const part = lastPart && !this.props.collapsed ? content?.querySelector(lastPart) : null;
    return part && content ? { part, at: this.placeIn(content, part) } : null;
  }

  private placeIn(content: HTMLElement, part: Element): number {
    return part.getBoundingClientRect().top - content.getBoundingClientRect().top;
  }

  override getSnapshotBeforeUpdate(previous: HeightSeatProps): number | null {
    const box = this.box.current;
    this.beforeLastPart = null;
    if (this.props.trial) {
      if (!previous.trial && box?.isConnected) {
        this.beforeTrial = box.getBoundingClientRect().height;
        stopHeight(box);
        release(box, null);
      }
      return null;
    }
    const fromTrial = previous.trial ? this.beforeTrial : null;
    this.beforeTrial = null;
    this.beforeStep =
      box && motions.has(box) && previous.step !== this.props.step
        ? (this.content.current?.getBoundingClientRect().height ?? null)
        : null;
    if (
      box &&
      this.props.lastPart &&
      (motions.has(box) || !Object.is(previous.motionKey, this.props.motionKey) || motionsAround(box).length > 0)
    ) {
      this.beforeLastPart = this.lastPartNow();
    }
    if (
      fromTrial === null &&
      Object.is(previous.motionKey, this.props.motionKey) &&
      Boolean(previous.collapsed) === Boolean(this.props.collapsed)
    ) {
      return null;
    }
    if (!box?.isConnected) return null;
    // The control that revealed a held card may itself leave in this commit.
    if (this.context && setOffByReader(box)) readerMoved.add(box);
    if (previous.roomKept && !this.props.roomKept && !this.props.collapsed) {
      const release = this.releaseDisclosure;
      this.releaseDisclosure = this.context?.keepRoom(box);
      release?.();
    }
    const from = fromTrial ?? box.getBoundingClientRect().height;
    this.beforeTopStep = this.topStep();
    // Held before the change reaches the page: no layout in between (a seat inside, the list) sees the row at its new
    // height, which near the end would pull the view's offset in with it.
    box.style.height = `${from}px`;
    this.beforeEndLine = motions.has(box) ? undefined : footerSlot(box);
    return from;
  }

  override componentDidUpdate(previous: HeightSeatProps, _state: unknown, from: number | null): void {
    const box = this.box.current;
    if (box && this.context && this.props.yields && (this.props.collapsed || from !== null)) {
      const taken = takenAbove(box, this.context);
      const stood = this.props.collapsed
        ? (this.context.paintedHeight(box) ?? box.getBoundingClientRect().height)
        : (from ?? 0);
      if (Math.abs(taken) >= 0.5) from = laidOutLength(Math.max(0, stood - taken));
    }
    if (box && from === null && this.beforeStep !== null) {
      const moved = (this.content.current?.getBoundingClientRect().height ?? this.beforeStep) - this.beforeStep;
      if (Math.abs(moved) >= 0.5) from = Math.max(0, box.getBoundingClientRect().height + moved);
    }
    // The step over the content is taken at once: eased with the rest, it would push the text down on the first frame and
    // take it back up as the row grows. What a row come over this one takes of it is where that row begins.
    if (box && from !== null && this.beforeTopStep !== null) {
      const by = (this.topStep() ?? 0) - this.beforeTopStep;
      const over = rowOver(box);
      if (by > 0) from += by;
      else if (by < 0 && over && this.context && !this.context.hasPainted(over)) {
        from += by;
        this.context.stepped(box, by);
        growMotions(over, -by);
      }
    }
    this.beforeTopStep = null;
    const last = this.beforeLastPart;
    this.beforeLastPart = null;
    if (box && last && this.content.current?.contains(last.part)) {
      const moved = this.placeIn(this.content.current, last.part) - last.at;
      if (Math.abs(moved) >= 0.5) {
        if (from !== null) {
          from = Math.max(0, from + moved);
          const [around] = motionsAround(box);
          if (around) growMotions(around, moved);
        } else growMotions(box, moved);
      }
    }
    // A height no longer held was let go of in this commit already (`FootHandover`).
    if (from === null || !box?.style.height) return;
    // A row a sent prompt comes to lead (the working line kept under it) lands with the prompt, as a mounted one does.
    const leads = !previous.leads && this.props.leads === true;
    this.ease(from, (leads || (previous.first === true && !this.props.first)) && !this.props.collapsed);
  }

  override componentWillUnmount(): void {
    const box = this.box.current;
    if (box) stopHeight(box);
    this.releaseDisclosure?.();
    // A seat easing shut that goes from the page (its row scrolled out of the window) has shut: its owner lets it go.
    if (this.props.collapsed) this.props.onLanded?.();
    if (this.watchedView) unwatchReaderInput(this.watchedView);
    this.watchedView = null;
  }

  /** `stood`: how open the box is drawn now. `stands`: what has been read of it already. */
  private ease(
    from: number,
    atOnce = false,
    stood = this.box.current ? opennessOf(this.box.current) : 1,
    stands?: MountedRow
  ): void {
    const box = this.box.current;
    const content = this.content.current;
    if (!box || !content) return;
    const collapsed = Boolean(this.props.collapsed);
    const opened = collapsed ? 0 : 1;
    const { arrow } = this.props;
    const held = collapsed && this.context?.shuts(box);
    const stacked = this.context?.stacks(box);
    const open =
      (arrow || stacked) && stood !== opened
        ? { from: stood, to: opened, arrow: arrow?.() ?? motions.get(box)?.open?.arrow ?? null }
        : null;
    const instant = atOnce || (stands ? stands.landsAtOnce : this.context?.landsAtOnce(box, collapsed));
    if (this.context && (readerMoved.has(box) || setOffByReader(box)) && box.closest(`[${TURN_END_MARK}]`)) {
      const previous = this.releaseDisclosure;
      this.releaseDisclosure = announceDisclosureToggle(box, content.getBoundingClientRect().height > from);
      previous?.();
    }
    easeHeight(box, content, {
      from,
      to: collapsed ? 0 : null,
      hold: collapsed,
      host: this.context,
      instant,
      held,
      stacked,
      open,
      endLine: stands?.endLine ?? this.beforeEndLine,
      laidOut: stands?.laidOut,
      onLand: this.landed,
    });
    this.beforeEndLine = undefined;
  }

  override render(): ReactNode {
    if (this.props.rowContent) return cloneElement(this.props.rowContent, { ref: this.bindRow });
    const { className = 'height-seat', contentClassName = 'height-seat-content', id, turnEnd, children } = this.props;
    return (
      <div
        ref={this.box}
        className={className}
        id={id}
        data-height-seat=""
        {...(turnEnd ? { [TURN_END_MARK]: '' } : {})}
      >
        <div ref={this.content} className={contentClassName}>
          {children}
        </div>
      </div>
    );
  }
}

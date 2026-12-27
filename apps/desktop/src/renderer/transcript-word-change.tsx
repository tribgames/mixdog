import { Component, createRef, type ReactNode } from 'react';
import { reducedMotion } from './markdown-stream-fade';

/** Words that take the place of others cross over into them where they stand, and what follows on the line slides along with
 *  the room they take. */
const CHANGE: KeyframeAnimationOptions = { duration: 120, easing: 'ease-out' };

/** A stretch of a line in one ink: `detail` is what the words are about. */
export interface WordRun {
  text: string;
  detail?: true;
}

const DIGIT = /\d/;
const LETTER = /[\p{Script=Latin}\p{Script=Cyrillic}\p{M}]/u;
/** Whether two characters side by side are read as one: a number, a word written in letters. */
const joined = (a: string | undefined, b: string | undefined): boolean =>
  a !== undefined &&
  b !== undefined &&
  ((DIGIT.test(a) && DIGIT.test(b)) || (LETTER.test(a) && LETTER.test(b)) || /\p{M}/u.test(b));

interface Glyph {
  text: string;
  detail: boolean;
  /** The first of its run, which stands a gap from the run before. */
  opens: boolean;
}

const glyphsOf = (runs: readonly WordRun[]): Glyph[] =>
  runs
    .filter((run) => run.text)
    .flatMap((run, at) =>
      Array.from(run.text, (text, index) => ({ text, detail: run.detail === true, opens: at > 0 && index === 0 }))
    );
const same = (a: Glyph | undefined, b: Glyph | undefined): boolean =>
  a !== undefined && b !== undefined && a.text === b.text && a.detail === b.detail && a.opens === b.opens;

export interface ChangedPart<T> {
  head: T;
  was: T;
  now: T;
  tail: T;
}

/** What of `now` stands as it did in `was`, from the start and to the end, and what takes the place of what between. */
function changedGlyphs(was: readonly Glyph[], now: readonly Glyph[]): ChangedPart<Glyph[]> {
  const most = Math.min(was.length, now.length);
  const splits = (glyphs: readonly Glyph[], at: number) =>
    !glyphs[at]?.opens && joined(glyphs[at - 1]?.text, glyphs[at]?.text);
  let head = 0;
  while (head < most && same(was[head], now[head])) head += 1;
  while (head > 0 && (splits(was, head) || splits(now, head))) head -= 1;
  let tail = 0;
  while (tail < most - head && same(was[was.length - 1 - tail], now[now.length - 1 - tail])) tail += 1;
  while (tail > 0 && (splits(was, was.length - tail) || splits(now, now.length - tail))) tail -= 1;
  return {
    head: now.slice(0, head),
    was: was.slice(head, was.length - tail),
    now: now.slice(head, now.length - tail),
    tail: now.slice(now.length - tail),
  };
}

export function changedPart(was: string, now: string): ChangedPart<string> {
  const said = (glyphs: readonly Glyph[]) => glyphs.map((glyph) => glyph.text).join('');
  const part = changedGlyphs(glyphsOf([{ text: was }]), glyphsOf([{ text: now }]));
  return { head: said(part.head), was: said(part.was), now: said(part.now), tail: said(part.tail) };
}

function drawn(document: Document, className: string, glyphs: readonly Glyph[]): HTMLSpanElement {
  const box = document.createElement('span');
  box.className = className;
  let run: HTMLElement | null = null;
  let detail = false;
  for (const glyph of glyphs) {
    if (glyph.opens) {
      box.append(document.createElement('i'));
      run = null;
    }
    if (!run || detail !== glyph.detail) {
      run = document.createElement(glyph.detail ? 'small' : 'span');
      box.append(run);
      detail = glyph.detail;
    }
    run.append(glyph.text);
  }
  return box;
}

/** Whether a part of `box` is cut short: its words end in an ellipsis. The light over them reaches past them. */
function isCut(box: Element): boolean {
  const walker = box.ownerDocument.createTreeWalker(box, NodeFilter.SHOW_TEXT);
  for (let text = walker.nextNode(); text; text = walker.nextNode()) {
    const range = box.ownerDocument.createRange();
    range.selectNode(text);
    let around = text.parentElement;
    while (around && around !== box && getComputedStyle(around).overflowX === 'visible') around = around.parentElement;
    if (around && range.getBoundingClientRect().width > around.getBoundingClientRect().width + 1) return true;
  }
  return false;
}

/** The change under way in a box, and what ends it. */
const under = new WeakMap<Element, () => void>();

/** `box` changes until `motions` have run, or another change of it begins: then what was `added` for it goes. */
function run(
  box: HTMLElement,
  added: readonly HTMLElement[],
  motions: readonly [Element, Keyframe[]][],
  rest?: () => void
): void {
  const running = motions.map(([element, frames]) => element.animate(frames, CHANGE));
  const end = () => {
    under.delete(box);
    for (const motion of running) motion.cancel();
    for (const element of added) element.remove();
    box.removeAttribute('data-changing');
    rest?.();
  };
  box.setAttribute('data-changing', '');
  under.set(box, end);
  if (running[0]) running[0].onfinish = end;
}

interface PaintedWords {
  said: readonly WordRun[];
  left: number;
  width: number;
  cut: boolean;
  lights: HTMLElement[];
}

/** The words of a line that goes from its header for another in the same commit, by the header. */
const leaving = new WeakMap<Element, Map<string, unknown>>();
const headerOf = (box: Element | null): Element | null => box?.closest('.tool-header') ?? null;

function leave(box: Element | null, name: string, painted: unknown): void {
  const header = headerOf(box);
  if (!header || !painted) return;
  const held = leaving.get(header) ?? new Map<string, unknown>();
  held.set(name, painted);
  leaving.set(header, held);
  queueMicrotask(() => leaving.delete(header));
}

const taken = (box: Element | null, name: string): unknown => {
  const header = headerOf(box);
  return header ? leaving.get(header)?.get(name) : undefined;
};

type Carries = 'in' | 'out';

interface ChangingWordsProps {
  said: readonly WordRun[];
  /** The box the words stand in, which cuts them short where they do not fit. */
  as?: 'b' | 'span';
  className?: string;
  /** Another line takes this one's place in its header (`out`), or this one took it from another (`in`). */
  carries?: Carries;
  /** Marks a line that tells of a call. */
  tool?: boolean;
  title?: string;
  /** What draws the words. */
  children: ReactNode;
}

const text = (runs: readonly WordRun[]): string =>
  runs.flatMap((run) => (run.text ? `${run.detail ? 1 : 0}${run.text}` : [])).join('\0');

/** Words of which only what changes is seen to change. */
export class ChangingWords extends Component<ChangingWordsProps> {
  private readonly box = createRef<HTMLElement>();

  private painted(said: readonly WordRun[]): PaintedWords | null {
    const box = this.box.current;
    if (!box?.isConnected || reducedMotion()) return null;
    const { left, width } = box.getBoundingClientRect();
    // The lit copy of words at work goes out over them.
    const lit = box.querySelectorAll<HTMLElement>('[data-active="true"]:not(.changing-light)');
    const lights = Array.from(lit, (word) => {
      const light = word.cloneNode(true) as HTMLElement;
      light.classList.add('changing-light');
      light.setAttribute('aria-hidden', 'true');
      light.style.left = `${word.getBoundingClientRect().left - left}px`;
      return light;
    });
    return { said, left, width, cut: isCut(box), lights };
  }

  override getSnapshotBeforeUpdate(before: ChangingWordsProps): PaintedWords | null {
    return text(before.said) === text(this.props.said) ? null : this.painted(before.said);
  }

  override componentDidUpdate(_before: ChangingWordsProps, _state: unknown, painted: PaintedWords | null): void {
    if (painted) this.change(painted);
  }

  override componentDidMount(): void {
    if (this.props.carries !== 'in') return;
    const painted = taken(this.box.current, 'words') as PaintedWords | undefined;
    if (painted && text(painted.said) !== text(this.props.said)) this.change(painted);
  }

  override componentWillUnmount(): void {
    if (this.props.carries === 'out') leave(this.box.current, 'words', this.painted(this.props.said));
  }

  private change({ said, left, width, cut, lights }: PaintedWords): void {
    const box = this.box.current;
    if (!box) return;
    under.get(box)?.();
    const at = box.getBoundingClientRect();
    const part = changedGlyphs(glyphsOf(said), glyphsOf(this.props.said));
    const whole = part.head.length + part.tail.length === 0;
    const shortened = cut || isCut(box);
    // Cut words have no room beside them to give, and what is cut away of words that stay cannot be told.
    if (Math.abs(at.left - left) >= 1 || (shortened && !(whole && said.length + this.props.said.length === 2))) return;
    const { ownerDocument: document } = box;
    const line = drawn(document, 'changing-words', part.head);
    line.setAttribute('aria-hidden', 'true');
    const place = document.createElement('span');
    place.className = 'changing-part';
    const was = drawn(document, 'changing-was', part.was);
    const now = drawn(document, 'changing-now', part.now);
    place.append(now, was);
    line.append(place, drawn(document, '', part.tail));
    box.prepend(line);
    box.append(...lights);
    const from = `${Math.min(was.getBoundingClientRect().width, width)}px`;
    const to = `${Math.min(now.getBoundingClientRect().width, at.width)}px`;
    was.style.width = from;
    now.style.width = to;
    run(
      box,
      [line, ...lights],
      [
        [place, [{ width: from }, { width: to }]],
        [now, [{ opacity: 0 }, { opacity: 1 }]],
        ...[was, ...lights].map((gone): [Element, Keyframe[]] => [gone, [{ opacity: 1 }, { opacity: 0 }]]),
      ]
    );
  }

  override render(): ReactNode {
    const { as: Tag = 'span', className, tool, title, children } = this.props;
    return (
      <Tag
        ref={(element) => {
          this.box.current = element;
        }}
        className={className}
        title={title}
        data-tool={tool ? '' : undefined}
      >
        {children}
      </Tag>
    );
  }
}

interface PaintedSlot {
  of: string;
  width: number;
  ghost: HTMLElement;
  shown: number;
}

interface ChangingSlotProps {
  /** What kind of thing stands here now, '' for nothing: one in the place of another crosses over, one that only counts on
   *  does not. */
  of: string;
  carries?: Carries;
  children?: ReactNode;
}

/** A place on a line for what comes and goes beside its words. At rest what it holds stands on the line itself. */
export class ChangingSlot extends Component<ChangingSlotProps> {
  private readonly box = createRef<HTMLSpanElement>();

  private painted(of: string): PaintedSlot | null {
    const box = this.box.current;
    const held = box?.firstElementChild;
    if (!box?.isConnected || !held || reducedMotion()) return null;
    const range = box.ownerDocument.createRange();
    range.selectNodeContents(held);
    const { width } = box.hasAttribute('data-changing') ? box.getBoundingClientRect() : range.getBoundingClientRect();
    const ghost = held.cloneNode(true) as HTMLElement;
    ghost.setAttribute('aria-hidden', 'true');
    return { of, width, ghost, shown: Number(getComputedStyle(held).opacity) };
  }

  override getSnapshotBeforeUpdate(before: ChangingSlotProps): PaintedSlot | null {
    return before.of === this.props.of ? null : this.painted(before.of);
  }

  override componentDidUpdate(_before: ChangingSlotProps, _state: unknown, painted: PaintedSlot | null): void {
    if (painted) this.change(painted);
  }

  override componentDidMount(): void {
    if (this.props.carries !== 'in') return;
    const painted = taken(this.box.current, 'slot') as PaintedSlot | undefined;
    if (painted && painted.of !== this.props.of) this.change(painted);
  }

  override componentWillUnmount(): void {
    if (this.props.carries === 'out') leave(this.box.current, 'slot', this.painted(this.props.of));
  }

  private change({ width: from, ghost, shown }: PaintedSlot): void {
    const box = this.box.current;
    const held = box?.firstElementChild as HTMLElement | null | undefined;
    if (!box?.parentElement || !held) return;
    under.get(box)?.();
    const range = box.ownerDocument.createRange();
    range.selectNodeContents(held);
    const to = range.getBoundingClientRect().width;
    if (from < 1 && to < 1) return;
    // A place that holds nothing takes no gap of the line either.
    const gap = Number.parseFloat(getComputedStyle(box.parentElement).columnGap) || 0;
    const room = (width: number) => ({ width: `${width}px`, marginLeft: `${width < 1 ? -gap : 0}px` });
    ghost.className = 'changing-was';
    ghost.style.width = `${from}px`;
    held.style.width = `${to}px`;
    box.append(ghost);
    run(
      box,
      [ghost],
      [
        [box, [room(from), room(to)]],
        [held, [{ opacity: 0 }, { opacity: 1 }]],
        [ghost, [{ opacity: shown }, { opacity: 0 }]],
      ],
      () => held.removeAttribute('style')
    );
  }

  override render(): ReactNode {
    return (
      <span ref={this.box} className="changing-slot">
        <span className="changing-now">{this.props.children}</span>
      </span>
    );
  }
}

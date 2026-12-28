import { Component, createRef, type ReactNode } from 'react';
import { reducedMotion } from './markdown-stream-fade';

/** What takes the place of another crosses over into it where it stands, and what follows on the line slides along with the
 *  room it takes. */
const CHANGE: KeyframeAnimationOptions = { duration: 120, easing: 'ease-out' };

/** The room on the line of what a place holds, its words as far as the line shows them. */
function widthOf(held: Element): number {
  const boxes = Array.from(held.children, (part) => part.getBoundingClientRect());
  if (boxes.length === 0) return 0;
  return Math.max(...boxes.map(({ right }) => right)) - Math.min(...boxes.map(({ left }) => left));
}

/** The change under way in a box, and what ends it. */
const under = new WeakMap<Element, () => void>();

interface PaintedSlot {
  width: number;
  ghost: HTMLElement;
  shown: number;
}

interface ChangingSlotProps {
  /** What kind of thing stands here now, '' for nothing: one in the place of another crosses over, one that only counts on
   *  does not. */
  of: string;
  children?: ReactNode;
}

/** A place on a line for what comes and goes beside its words. At rest what it holds stands on the line itself. */
export class ChangingSlot extends Component<ChangingSlotProps> {
  private readonly box = createRef<HTMLSpanElement>();

  override getSnapshotBeforeUpdate(before: ChangingSlotProps): PaintedSlot | null {
    const box = this.box.current;
    const held = box?.firstElementChild;
    if (before.of === this.props.of || !box?.isConnected || !held || reducedMotion()) return null;
    const ghost = held.cloneNode(true) as HTMLElement;
    ghost.setAttribute('aria-hidden', 'true');
    if (!box.hasAttribute('data-changing')) return { width: widthOf(held), ghost, shown: 1 };
    return { width: box.getBoundingClientRect().width, ghost, shown: Number(getComputedStyle(held).opacity) };
  }

  override componentDidUpdate(_before: ChangingSlotProps, _state: unknown, painted: PaintedSlot | null): void {
    if (painted) this.change(painted);
  }

  private change({ width: from, ghost, shown }: PaintedSlot): void {
    const box = this.box.current;
    const held = box?.firstElementChild as HTMLElement | null | undefined;
    if (!box?.parentElement || !held) return;
    under.get(box)?.();
    const to = widthOf(held);
    if (from < 1 && to < 1) return;
    // A place that holds nothing takes no gap of the line either.
    const gap = Number.parseFloat(getComputedStyle(box.parentElement).columnGap) || 0;
    const room = (width: number) => ({ width: `${width}px`, marginLeft: `${width < 1 ? -gap : 0}px` });
    ghost.className = 'changing-was';
    ghost.style.width = `${from}px`;
    held.style.width = `${to}px`;
    box.append(ghost);
    const motions: [Element, Keyframe[]][] = [
      [box, [room(from), room(to)]],
      [held, [{ opacity: 0 }, { opacity: 1 }]],
      [ghost, [{ opacity: shown }, { opacity: 0 }]],
    ];
    const running = motions.map(([element, frames]) => element.animate(frames, CHANGE));
    const end = () => {
      under.delete(box);
      for (const motion of running) motion.cancel();
      ghost.remove();
      box.removeAttribute('data-changing');
      held.removeAttribute('style');
    };
    box.setAttribute('data-changing', '');
    under.set(box, end);
    if (running[0]) running[0].onfinish = end;
  }

  override render(): ReactNode {
    return (
      <span ref={this.box} className="changing-slot">
        <span className="changing-now">{this.props.children}</span>
      </span>
    );
  }
}

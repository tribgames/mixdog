import type { SeparatePoint } from '../../shared/separate-window';

/** What a held item does while it is inside its strip or its window. */
export interface InnerCarry {
  begin(at: SeparatePoint): void;
  move(at: SeparatePoint): void;
  drop(at: SeparatePoint): void;
  /** Escape, or the item leaves for a window of its own. */
  cancel(): void;
}

/** A dragover goes on while the pointer rests, for the lists that scroll under it. */
const REST_MS = 50;
const STRIP_EDGE_PX = 24;
const STRIP_STEP_PX = 12;

let firing = false;
/** Whether the drag event under way is one of `nativeCarry`'s. */
export const carriesNative = (): boolean => firing;

/** Chromium keeps no drop effect on a transfer a script made, and a list answers a drag with one. */
function scriptedTransfer(): DataTransfer {
  const transfer = new DataTransfer();
  Object.defineProperty(transfer, 'dropEffect', { value: 'none', writable: true });
  return transfer;
}

/** The drag and drop events of `source`, made from the pointer: what takes a dragged tab or row inside this window takes it
 *  the same way when the pointer itself is held. */
export function nativeCarry(source: HTMLElement): InnerCarry {
  let transfer: DataTransfer | null = null;
  let over: Element | null = null;
  let taken = false;
  let last: SeparatePoint = { x: 0, y: 0 };
  let rest: ReturnType<typeof setInterval> | undefined;

  /** False when a listener called `preventDefault`. */
  const fire = (target: Element, type: string, relatedTarget: Element | null = null): boolean => {
    const event = new DragEvent(type, {
      bubbles: true,
      cancelable: true,
      composed: true,
      clientX: last.x,
      clientY: last.y,
      dataTransfer: transfer,
      relatedTarget,
    });
    firing = true;
    try {
      return target.dispatchEvent(event);
    } finally {
      firing = false;
    }
  };
  const hover = () => {
    if (!transfer) return;
    const target = document.elementFromPoint(last.x, last.y);
    if (target !== over) {
      const left = over;
      over = target;
      if (target) fire(target, 'dragenter', left);
      if (left) fire(left, 'dragleave', target);
    }
    if (!target) {
      taken = false;
      return;
    }
    transfer.dropEffect = 'move';
    taken = !fire(target, 'dragover') && (transfer.dropEffect as string) !== 'none';
  };
  const end = (dropped: boolean) => {
    if (!transfer) return;
    clearInterval(rest);
    transfer.dropEffect = dropped ? 'move' : 'none';
    fire(source, 'dragend');
    transfer = null;
    over = null;
  };
  return {
    begin(at) {
      last = at;
      transfer = scriptedTransfer();
      if (!fire(source, 'dragstart')) {
        transfer = null;
        return;
      }
      rest = setInterval(() => {
        const strip = over?.closest('.workspace-tabs');
        const box = strip?.getBoundingClientRect();
        if (box && last.x < box.left + STRIP_EDGE_PX) strip?.scrollBy({ left: -STRIP_STEP_PX });
        else if (box && last.x > box.right - STRIP_EDGE_PX) strip?.scrollBy({ left: STRIP_STEP_PX });
        hover();
      }, REST_MS);
    },
    move(at) {
      last = at;
      hover();
    },
    drop(at) {
      last = at;
      hover();
      const dropped = taken && over !== null;
      if (over) fire(over, dropped ? 'drop' : 'dragleave');
      end(dropped);
    },
    cancel() {
      if (over) fire(over, 'dragleave');
      end(false);
    },
  };
}

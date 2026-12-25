import { reducedMotion } from '../markdown-stream-fade';

const GLIDE = 'transform 320ms cubic-bezier(0.22, 0.8, 0.24, 1)';
/** Travel before a drag is the strip's, or left to the panel as an upward or downward one. */
const LOCK_PX = 5;
/** Release speed, in px/ms, that turns the page on its own. */
const FLICK_PX_PER_MS = 0.3;
/** The part of the width after which a slow drag turns the page. */
const FAR = 0.35;

interface Drag {
  id: number;
  x: number;
  y: number;
  at: number;
  /** Where the strip stood when the drag took it. */
  from: number;
  /** Its last places; none until it carries the strip. */
  trail: { x: number; at: number }[];
}

/** Turns the pages of a banner's strip, which stand side by side. Everything moves it alike: it stands some points beside
 *  its page, and glides back to none. `onTurn` tells the page as soon as the strip leaves for it. */
export function turnPages(
  banner: HTMLElement,
  strip: HTMLElement,
  count: number,
  onTurn: (page: number) => void
): { turn(to: number): void; stop(): void } {
  let page = 0;
  const width = () => strip.clientWidth;
  const stand = (away: number, glide = false) => {
    strip.style.transition = glide && !reducedMotion() ? GLIDE : 'none';
    strip.style.transform = `translateX(calc(${-100 * page}% + ${away}px))`;
  };
  /** Stops the strip where it is, also in the middle of a glide. */
  const hold = () => {
    const away = new DOMMatrix(getComputedStyle(strip).transform).m41 + page * width();
    stand(away);
    return away;
  };
  const carry = (away: number) => {
    if (reducedMotion()) return;
    const pastEnd = away > 0 ? page === 0 : page === count - 1;
    const far = Math.abs(away);
    const room = width() * 0.4;
    // Past either end it follows less and less.
    stand(Math.sign(away) * (pastEnd ? room * (1 - 1 / ((far * 0.55) / room + 1)) : Math.min(far, width())));
  };
  const turn = (to: number) => {
    const steps = to - page;
    if (steps && to >= 0 && to < count) {
      const away = hold();
      page = to;
      onTurn(page);
      stand(away + steps * width());
      // The glide starts from there.
      strip.getBoundingClientRect();
    } else if (steps && !reducedMotion()) {
      strip.animate({ translate: ['0', `${-Math.sign(steps) * 10}px`, '0'] }, { duration: 260, easing: 'ease-out' });
    }
    stand(0, true);
  };
  /** Let go `away` from its page, at `speed` px/ms: a flick turns it, a long way too, a short one springs back. */
  const letGo = (away: number, speed: number) => {
    const way = Math.sign(away);
    const onward = Math.sign(speed) !== -way && (Math.abs(speed) > FLICK_PX_PER_MS || Math.abs(away) > width() * FAR);
    const to = onward ? page - way : page;
    if (to >= 0 && to < count) turn(to);
    else stand(0, true);
  };

  const { on, off } = listening(banner);
  let drag: Drag | null = null;
  /** The last press carried the strip: a click it still ends in, as on iOS, presses nothing. */
  let carried = false;
  on('pointerdown', ({ button, isPrimary, pointerId, clientX, clientY, timeStamp }) => {
    carried = false;
    if (button !== 0 || !isPrimary) return;
    drag = { id: pointerId, x: clientX, y: clientY, at: timeStamp, from: 0, trail: [] };
  });
  const endDrag = ({ pointerId, type, timeStamp }: PointerEvent) => {
    if (pointerId !== drag?.id) return;
    const { trail, from, x } = drag;
    drag = null;
    const end = trail.at(-1);
    if (!end) return;
    carried = true;
    delete banner.dataset.carried;
    const first = trail.find((place) => timeStamp - place.at < 100) ?? end;
    const speed = type === 'pointerup' ? (end.x - first.x) / Math.max(1, timeStamp - first.at) : 0;
    letGo(from + end.x - x, speed);
  };
  on('pointermove', (event) => {
    const { pointerId, buttons, clientX: x, clientY: y, timeStamp: at } = event;
    if (pointerId !== drag?.id) return;
    // Its button came up unseen: outside the banner before the drag took the pointer, or while another one was down.
    if (!(buttons & 1)) {
      endDrag(event);
      return;
    }
    if (!drag.trail.length) {
      const across = Math.abs(x - drag.x);
      const down = Math.abs(y - drag.y);
      if (Math.max(across, down) < LOCK_PX) return;
      if (down > across) {
        drag = null;
        return;
      }
      drag = { ...drag, x, from: hold(), trail: [{ x: drag.x, at: drag.at }] };
      banner.setPointerCapture(pointerId);
      banner.dataset.carried = '';
    }
    drag.trail = [...drag.trail.filter((place) => at - place.at < 80), { x, at }];
    carry(drag.from + x - drag.x);
  });
  on('pointerup', endDrag);
  on('pointercancel', endDrag);
  on('lostpointercapture', (event) => {
    // What a finger came down on loses it to the banner first.
    if (event.target === banner) endDrag(event);
  });
  on(
    'click',
    (event) => {
      // A key's click counts no presses.
      if (!carried || !event.detail) return;
      event.preventDefault();
      event.stopPropagation();
    },
    { capture: true }
  );

  let roll: { away: number; quiet?: ReturnType<typeof setTimeout> } | null = null;
  // What a trackpad still sends after a swipe that turned the page is not the next swipe.
  let spent: { at: number; rate: number } | null = null;
  let before = 0;
  const settle = () => {
    if (roll) letGo(roll.away, 0);
    roll = null;
  };
  on(
    'wheel',
    (event) => {
      const across = sideways(event);
      if (!across) return;
      event.preventDefault();
      const at = event.timeStamp;
      const rate = Math.abs(across) / Math.min(250, Math.max(8, at - before));
      before = at;
      if (spent && at - spent.at < 250 && rate < spent.rate * 1.6 + 0.4) {
        spent = { at, rate: Math.max(rate, spent.rate * 0.8) };
        return;
      }
      spent = null;
      roll ??= { away: hold() };
      roll.away -= across;
      carry(roll.away);
      clearTimeout(roll.quiet);
      if (Math.abs(roll.away) < width() / 2) roll.quiet = setTimeout(settle, 120);
      else {
        settle();
        spent = { at, rate };
      }
    },
    { passive: false }
  );
  return {
    turn,
    stop: () => {
      clearTimeout(roll?.quiet);
      off();
    },
  };
}

/** How far a wheel moves sideways; 0 for one that scrolls up or down, or zooms. */
function sideways({ deltaX, deltaY, shiftKey, ctrlKey }: WheelEvent): number {
  if (ctrlKey) return 0;
  if (shiftKey) return deltaX || deltaY;
  return Math.abs(deltaX) > Math.abs(deltaY) ? deltaX : 0;
}

function listening(target: HTMLElement) {
  const stops: (() => void)[] = [];
  const on = <Type extends keyof HTMLElementEventMap>(
    type: Type,
    run: (event: HTMLElementEventMap[Type]) => void,
    options?: AddEventListenerOptions
  ) => {
    target.addEventListener(type, run, options);
    stops.push(() => target.removeEventListener(type, run, options));
  };
  return {
    on,
    off: () => {
      for (const stop of stops) stop();
    },
  };
}

/** The banner stands under the panel's list, not in it: an upward or downward scroll over the banner goes on in the list. */
export function scrollPanelList(banner: HTMLElement): () => void {
  const { on, off } = listening(banner);
  const scroll = (top: number) => {
    const lists = banner.closest('.workbench-side-panel')?.querySelectorAll('.session-sidebar-scroll') ?? [];
    // A view kept from before stands there too, hidden.
    [...lists].find((list) => list.clientHeight)?.scrollBy(0, top);
  };
  let last = 0;
  on(
    'wheel',
    (event) => {
      if (!event.shiftKey && !event.ctrlKey && !sideways(event)) scroll(event.deltaY);
    },
    { passive: true }
  );
  on(
    'touchstart',
    ({ touches }) => {
      last = touches[0].clientY;
    },
    { passive: true }
  );
  on(
    'touchmove',
    ({ touches }) => {
      if (!('carried' in banner.dataset)) scroll(last - touches[0].clientY);
      last = touches[0].clientY;
    },
    { passive: true }
  );
  return off;
}

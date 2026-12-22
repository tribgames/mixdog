// A frame clock and a block layout for jsdom, for tests that watch a card's height ease
// (transcript-height-motion.tsx): frames run only when the test runs them, at the time it sets, and every element is
// as tall as its inline `height`, else as `boxHeight(element, stacked)` says (`stacked()`: its children's heights
// added up), else as its children stacked.

/** The row-height motion (transcript-height-motion.tsx): 200ms on cubic-bezier(0.2, 0, 0, 1), the island slot's. */
export const MOTION_MS = 200;

/** CSS `cubic-bezier(x1, y1, x2, y2)` at `x`, by bisection on the curve's x (CSS Easing Functions §3.2). */
export function cssCubicBezier(x1, y1, x2, y2) {
  const at = (p0, p1, t) => 3 * p0 * t * (1 - t) ** 2 + 3 * p1 * t ** 2 * (1 - t) + t ** 3;
  return (x) => {
    if (x <= 0) return 0;
    if (x >= 1) return 1;
    let low = 0;
    let high = 1;
    for (let round = 0; round < 60; round += 1) {
      const mid = (low + high) / 2;
      if (at(x1, x2, mid) < x) low = mid;
      else high = mid;
    }
    return at(y1, y2, (low + high) / 2);
  };
}

export const emphasized = cssCubicBezier(0.2, 0, 0, 1);

/** Where a motion from `from` to `to` px puts a box at `elapsed` ms of the motion's clock: what is left of it is a whole
 *  number of device pixels, on a page with one to a CSS pixel. */
export const easedAt = (from, to, elapsed) =>
  to - Math.round((to - from) * (1 - emphasized(Math.min(1, elapsed / MOTION_MS))));

export function installHeightMotion(window, boxHeight, { reduced = false } = {}) {
  const saved = {
    requestAnimationFrame: window.requestAnimationFrame,
    cancelAnimationFrame: window.cancelAnimationFrame,
    rect: window.HTMLElement.prototype.getBoundingClientRect,
    now: Object.getOwnPropertyDescriptor(window.performance, 'now'),
    matchMedia: window.matchMedia,
  };
  let now = 1_000;
  let nextId = 0;
  const frames = new Map();
  window.requestAnimationFrame = (callback) => {
    nextId += 1;
    frames.set(nextId, callback);
    return nextId;
  };
  window.cancelAnimationFrame = (id) => void frames.delete(id);
  Object.defineProperty(window.performance, 'now', { configurable: true, value: () => now });
  window.matchMedia = (query) => ({
    matches: reduced && query.includes('prefers-reduced-motion'),
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
  });

  const stacked = (element) => {
    let sum = 0;
    for (const child of element.children) sum += heightOf(child);
    return sum;
  };
  const heightOf = (element) => {
    const inline = element.style?.height;
    if (inline) return Number.parseFloat(inline);
    if (element.hidden) return 0;
    const own = boxHeight(element, () => stacked(element));
    return own === undefined ? stacked(element) : own;
  };
  const topOf = (element) => {
    const parent = element.parentElement;
    if (!parent) return 0;
    let top = topOf(parent);
    for (let sibling = parent.firstElementChild; sibling && sibling !== element; sibling = sibling.nextElementSibling) {
      top += heightOf(sibling);
    }
    return top;
  };
  window.HTMLElement.prototype.getBoundingClientRect = function getBoundingClientRect() {
    const height = heightOf(this);
    const top = topOf(this);
    return { top, bottom: top + height, height, left: 0, right: 600, width: 600, x: 0, y: top };
  };

  return {
    heightOf,
    topOf,
    /** Lets `ms` pass, then runs every frame asked for so far as one frame at that time. */
    frame(ms = 0) {
      now += ms;
      const due = [...frames];
      frames.clear();
      for (const [, callback] of due) callback(now);
    },
    /** Frames asked for and not yet run. */
    queued: () => frames.size,
    restore() {
      window.requestAnimationFrame = saved.requestAnimationFrame;
      // A seat unmounted after this still cancels the frame it asked for.
      window.cancelAnimationFrame = saved.cancelAnimationFrame ?? (() => {});
      window.HTMLElement.prototype.getBoundingClientRect = saved.rect;
      if (saved.now) Object.defineProperty(window.performance, 'now', saved.now);
      else delete window.performance.now;
      window.matchMedia = saved.matchMedia;
    },
  };
}

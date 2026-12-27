/** How often streamed text reveals and fades on a faster screen, each step a draw of the whole window (Infinity: with every
 *  frame, whatever the screen). 60 draws a 165 Hz window a third less while a reply streams. */
export const STREAM_STEPS_PER_SECOND = Number.POSITIVE_INFINITY;
/** A screen is faster when its frames take less than this share of a step (for 60 steps, above 109 Hz: 100 Hz is not, 120 Hz
 *  is); on any other, text steps with every frame. */
const FAST_FRAME_SHARE = 0.55;
/** The screen's rate is read over this many frames in a row: how far off its time one frame comes hardly moves it. */
const RATE_FRAMES = 16;
/** A fast screen is one no longer after this many frames without a run at its rate: late frames only ever read as slower. */
const SLOW_FRAMES = 2 * RATE_FRAMES;
/** Two frames farther apart tell no rate: nothing streamed between them. */
const FRAME_GAP_MS = 50;

/** The fade's own easing (22-markdown.css), cubic-bezier(0.37, 0.55, 0.86, 0.88), at `share` of its time. */
function fadeEase(share: number): number {
  const curve = (t: number, first: number, second: number) =>
    3 * (1 - t) ** 2 * t * first + 3 * (1 - t) * t ** 2 * second + t ** 3;
  let low = 0;
  let high = 1;
  for (let round = 0; round < 20; round += 1) {
    const middle = (low + high) / 2;
    if (curve(middle, 0.37, 0.86) < share) low = middle;
    else high = middle;
  }
  return curve(low, 0.55, 0.88);
}

/** That curve over `durationMs` as a CSS easing that holds each value for `stepMs`. */
function steppedFade(stepMs: number, durationMs: number): string {
  const stops: string[] = [];
  for (let step = 0; step * stepMs < durationMs; step += 1) {
    const share = (step * stepMs) / durationMs;
    const end = Math.min(1, share + stepMs / durationMs);
    stops.push(`${fadeEase(share).toFixed(3)} ${(share * 100).toFixed(2)}% ${(end * 100).toFixed(2)}%`);
  }
  return `linear(${stops.join(', ')})`;
}

/** The steps every streamed reply of the window shares, counted from the document timeline's origin, as the decorative loops'
 *  are (decorative-motion-sync): replies stepping apart would each add their own window frames. */
export function createStreamClock(stepsPerSecond = STREAM_STEPS_PER_SECOND) {
  const stepMs = 1000 / stepsPerSecond;
  const easings = new Map<number, string>();
  /** The frames in a row the rate is read over, oldest first. */
  let run: number[] = [];
  let slowFrames = 0;
  let fast = false;
  let ranStep = Number.NaN;
  let ranAt = Number.NaN;
  const readRate = (at: number) => {
    const last = run.at(-1);
    if (at === last) return;
    if (last === undefined || !(at - last > 0 && at - last < FRAME_GAP_MS)) run = [];
    run.push(at);
    if (run.length <= RATE_FRAMES) return;
    const first = run.shift() as number;
    if ((at - first) / RATE_FRAMES < stepMs * FAST_FRAME_SHARE) {
      fast = true;
      slowFrames = 0;
    } else {
      slowFrames += 1;
      if (slowFrames >= SLOW_FRAMES) fast = false;
    }
  };
  return {
    /** Whether the animation frame at `at` (its timestamp) takes a step; every caller of one frame gets the same answer. */
    due(at: number): boolean {
      readRate(at);
      const step = Math.floor(at / stepMs);
      if (fast && step === ranStep && at !== ranAt) return false;
      ranStep = step;
      ranAt = at;
      return true;
    },
    /** The delay and easing that put a fade of `durationMs` created now, begun `elapsed` ms ago, on the clock's steps.
     *  Null: the fade runs with every frame. */
    fade(elapsed: number, durationMs: number): { delayMs: number; easing: string } | null {
      if (!fast) return null;
      const now = Number(document.timeline.currentTime);
      const easing = easings.get(durationMs) ?? steppedFade(stepMs, durationMs);
      easings.set(durationMs, easing);
      return { delayMs: -(Math.round(elapsed / stepMs) * stepMs + (now % stepMs)), easing };
    },
  };
}

export const streamClock = createStreamClock();

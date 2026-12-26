import type { NativeImage } from 'electron';

/** Longest a page may take to load before it is pictured as it stands: a stalled address must not keep its card empty. */
export const PAGE_SETTLE_LIMIT_MS = 15_000;
/** Longest a loaded page that shows nothing yet is given to draw something, and how often it is looked at meanwhile. */
export const CONTENT_WAIT_MS = 5_000;
const CONTENT_STEP_MS = 500;

/** Captures are compared and judged at this width: not every pixel of a full-resolution bitmap. */
const SAMPLE_WIDTH = 64;

/** Downscaled bitmap (or PNG fallback in lightweight test fakes) of a capture. */
export function stabilitySample(image: NativeImage): Buffer {
  const { width } = image.getSize();
  const scaled =
    width > SAMPLE_WIDTH && typeof image.resize === 'function'
      ? image.resize({ width: SAMPLE_WIDTH, quality: 'good' })
      : image;
  return typeof scaled.toBitmap === 'function' ? scaled.toBitmap() : scaled.toPNG();
}

/** `sleep` that ends early once `signal` aborts. */
export const pauseAbortable = (ms: number, signal?: AbortSignal): Promise<void> =>
  new Promise<void>((resolve) => {
    if (signal?.aborted) return resolve();
    const done = () => {
      clearTimeout(timer);
      signal?.removeEventListener('abort', done);
      resolve();
    };
    const timer = setTimeout(done, ms);
    signal?.addEventListener('abort', done, { once: true });
  });

/** `work`, given up with the reason `life` ends for, or with the error `late` makes once `ms` have passed; its signal
 *  aborts then. */
export async function withDeadline<T>(
  life: AbortSignal,
  ms: number,
  late: () => Error,
  work: (signal: AbortSignal) => Promise<T>
): Promise<T> {
  life.throwIfAborted();
  const controller = new AbortController();
  let giveUp = (_reason: unknown): void => {};
  const givenUp = new Promise<never>((_resolve, reject) => {
    giveUp = (reason) => {
      reject(reason);
      controller.abort(reason);
    };
  });
  const ended = () => giveUp(life.reason);
  life.addEventListener('abort', ended, { once: true });
  const timer = setTimeout(() => giveUp(late()), ms);
  try {
    return await Promise.race([work(controller.signal), givenUp]);
  } finally {
    clearTimeout(timer);
    life.removeEventListener('abort', ended);
  }
}

/** In a page: whether it has painted any text, image or canvas. */
const CONTENT_DRAWN = "performance.getEntriesByName('first-contentful-paint').length > 0";

/** Whether `image` shows something: more than one flat colour, or one the page itself drew. */
export async function showsContent(image: NativeImage, run: (script: string) => Promise<unknown>): Promise<boolean> {
  if (image.isEmpty()) return false;
  const sample = stabilitySample(image);
  const flat = sample.length >= 8 && sample.every((byte, at) => at < 4 || byte === sample[at - 4]);
  return !flat || (await run(CONTENT_DRAWN)) === true;
}

/** `image`, or, while it shows nothing, the first later capture that does; null when none does within `waitMs`. A page
 *  not on screen paints only while it is captured, so nothing in it can say when it has drawn. */
export async function captureWithContent(
  image: NativeImage,
  capture: () => Promise<NativeImage>,
  run: (script: string) => Promise<unknown>,
  waitMs: number,
  signal?: AbortSignal
): Promise<NativeImage | null> {
  let latest = image;
  for (let left = waitMs; !(await showsContent(latest, run)); left -= CONTENT_STEP_MS) {
    if (left <= 0 || signal?.aborted) return null;
    await pauseAbortable(CONTENT_STEP_MS, signal);
    latest = await capture();
  }
  return latest;
}

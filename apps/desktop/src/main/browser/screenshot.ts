import type { WebContents } from 'electron';

import type { BrowserCdpPort } from './cdp';
import { browserPageDrawn, browserPageDrawnWithin } from './page-hosts';
import { timedBrowserOperation } from './timing';
import { createElementCapture } from './screenshot-element';
import { BrowserScreenshotRestoreError, captureViaCdp, captureViaNative } from './screenshot-engines';
import { anchorPinnedLayout, fullPageRect } from './screenshot-full-page';
import type { EncodedBrowserScreenshot, ScreenshotCropInput } from './screenshot-image';
import { captureTiledDocument } from './screenshot-tiles';
import { normalizeScreenshotOptions } from './screenshot-policy';
import type { BrowserVisualPrivacy } from './visual-privacy';
export {
  normalizeScreenshotOptions,
  type BrowserScreenshotFormat,
  type BrowserScreenshotOptions,
} from './screenshot-policy';
/** The display stream's existing base64 frame, separate from tool captures. */
export type BrowserScreenshotCapture = Omit<EncodedBrowserScreenshot, 'bytes' | 'base64'> & { data: string };
type EngineName = 'CDP' | 'native';
type Engines = Record<EngineName, () => Promise<ScreenshotCropInput | null>>;

/** The first engine that yields a usable image wins; every miss is kept so
 *  the final failure names what each engine said. A failed rollback and a
 *  caller's abort end the attempt outright. */
async function firstUsableCapture(
  engines: Engines,
  order: readonly EngineName[],
  signal?: AbortSignal
): Promise<ScreenshotCropInput> {
  const errors: Error[] = [];
  for (const name of order) {
    try {
      signal?.throwIfAborted();
      const data = await engines[name]();
      signal?.throwIfAborted();
      if (data) return data;
      throw new Error('no usable screenshot within the requested dimensions and image limits');
    } catch (error) {
      if (error instanceof BrowserScreenshotRestoreError) throw error;
      if (signal?.aborted) throw signal.reason || error;
      errors.push(new Error(`${name}: ${error instanceof Error ? error.message : String(error)}`, { cause: error }));
    }
  }
  throw new AggregateError(errors, `screenshot capture failed; ${errors.map((error) => error.message).join('; ')}`);
}

export function createBrowserScreenshotService(
  cdp: BrowserCdpPort,
  screenshotTimeoutMs: number,
  nativeTimeoutMs: number,
  visualPrivacy?: BrowserVisualPrivacy,
  /** The page draws until the returned release (page-power's `picture`). */
  whilePictured?: (guest: WebContents) => () => void
) {
  /** What is left of `ms` within the capture's one limit: a CDP attempt and a native one, whatever goes before them. */
  function withinDeadline(): (ms: number) => number {
    const deadline = performance.now() + screenshotTimeoutMs + nativeTimeoutMs;
    return (ms) => {
      const left = deadline - performance.now();
      if (left <= 0) throw new Error('screenshot capture timed out');
      return Math.min(ms, left);
    };
  }

  async function captureDrawn(
    limit: ReturnType<typeof withinDeadline>,
    guest: WebContents,
    background: boolean,
    rawOptions: {
      format?: unknown;
      quality?: unknown;
      fullPage?: unknown;
    } = {},
    signal?: AbortSignal,
    retainCropSource = false
  ): Promise<ScreenshotCropInput> {
    const options = normalizeScreenshotOptions(rawOptions);
    signal?.throwIfAborted();
    const finishPrivacyCheck = await visualPrivacy?.(guest, signal);
    const failures: unknown[] = [];
    try {
      if (options.fullPage) await anchorPinnedLayout(cdp, guest, true, signal);
      const slow = () => ({ timeoutMs: limit(screenshotTimeoutMs) });
      const fullPageClip = options.fullPage ? await fullPageRect(cdp, slow(), guest, signal) : undefined;
      if (fullPageClip) {
        const data = await captureTiledDocument(
          cdp,
          guest,
          fullPageClip,
          options,
          limit(screenshotTimeoutMs),
          nativeTimeoutMs,
          signal,
          // The element crop is the caller that keeps its source.
          !retainCropSource
        );
        return { ...data, pageRect: fullPageClip };
      }
      try {
        guest.invalidate();
      } catch {
        /* teardown can reject repaint */
      }
      const engines: Engines = {
        CDP: () => captureViaCdp(cdp, slow(), guest, options, signal, retainCropSource),
        native: () => captureViaNative(guest, options, limit(nativeTimeoutMs), signal),
      };
      const order: EngineName[] = background ? ['native', 'CDP'] : ['CDP', 'native'];
      return await firstUsableCapture(engines, order, signal);
    } catch (error) {
      failures.push(error);
      throw error;
    } finally {
      if (options.fullPage) {
        try {
          await anchorPinnedLayout(cdp, guest, false);
        } catch (error) {
          failures.push(error);
          // biome-ignore lint/correctness/noUnsafeFinally: a failed restore must surface, carrying the capture's own error in `failures`
          throw new BrowserScreenshotRestoreError('layout', failures);
        }
      }
      if (!failures.length) await finishPrivacyCheck?.();
    }
  }

  async function capture(
    guest: WebContents,
    background: boolean,
    options?: Parameters<typeof captureDrawn>[3],
    signal?: AbortSignal,
    retainCropSource?: boolean
  ): Promise<ScreenshotCropInput> {
    const limit = withinDeadline();
    const release = whilePictured?.(guest);
    try {
      if (!(await browserPageDrawnWithin(browserPageDrawn(guest), limit(screenshotTimeoutMs), signal))) {
        throw new Error('the page woke and has not drawn yet; it may be busy or hang');
      }
      if (guest.isCrashed()) throw new Error('browser page crashed');
      return await captureDrawn(limit, guest, background, options, signal, retainCropSource);
    } finally {
      release?.();
    }
  }

  return {
    prepareVisualOutput: (guest: WebContents, signal?: AbortSignal) => visualPrivacy?.(guest, signal),
    capture: timedBrowserOperation(
      'screenshot',
      (
        guest: WebContents,
        background: boolean,
        options?: Parameters<typeof capture>[2],
        signal?: AbortSignal
      ): Promise<EncodedBrowserScreenshot> => capture(guest, background, options, signal)
    ),
    captureElement: timedBrowserOperation(
      'screenshot',
      createElementCapture((guest, background, options, signal) => capture(guest, background, options, signal, true))
    ),
  };
}

import type { App, WebContents } from 'electron';

/** What a page may take to answer, to draw and to give a picture, each: the pane reports a display that takes longer. */
const BLANK_AFTER_MS = 2500;
/** How long the pictures may take to come back, a new GPU process included, and how often they are asked for. */
const PICTURE_WAIT_MS = 10_000;
const PICTURE_RETRY_MS = 250;

interface NativeFallbackHost {
  app: Pick<App, 'on' | 'off'>;
  views: {
    /** Takes every page out of its window; who showed one. */
    giveUp(): string[];
    isShown(guest: WebContents): boolean;
  };
  /** The viewer's page as a picture; rejects while there is none. */
  picture(viewer: string): Promise<unknown>;
  /** `viewer` shows no page natively any more. */
  ended(viewer: string): void;
  log?(event: string, data: Record<string, unknown>): void;
}

const within = <T>(work: Promise<T>, ms: number): Promise<T | undefined> =>
  new Promise((resolve) => {
    const timer = setTimeout(() => resolve(undefined), ms);
    const settle = (value?: T) => {
      clearTimeout(timer);
      resolve(value);
    };
    work.then(settle, () => settle());
  });

/** The page answers and counts itself seen, and still has neither a frame to draw in nor a picture. Undefined: it does
 *  not answer, so nothing can be told. */
async function isBlank(guest: WebContents): Promise<boolean | undefined> {
  const seen = await within(guest.executeJavaScript('document.visibilityState'), BLANK_AFTER_MS);
  if (!seen) return undefined;
  if (seen !== 'visible') return false;
  const draws = guest.executeJavaScript('new Promise((drawn) => requestAnimationFrame(() => drawn(true)))');
  if (await within(draws, BLANK_AFTER_MS)) return false;
  const picture = await within(guest.capturePage({ x: 0, y: 0, width: 1, height: 1 }), BLANK_AFTER_MS);
  return !picture || picture.isEmpty();
}

/** The way back from pages shown natively: once that fails, every page is a picture for as long as the app runs. */
export function createNativeFallback(host: NativeFallbackHost) {
  let off = false;
  let disposed = false;
  /** Pages that drew in a window, or are being looked at. */
  const looked = new WeakSet<WebContents>();

  async function pictured(viewer: string): Promise<boolean> {
    for (const end = Date.now() + PICTURE_WAIT_MS; !disposed && Date.now() < end; ) {
      const frame = (await host.picture(viewer).catch(() => null)) as { image?: unknown } | null;
      if (frame?.image) return true;
      await new Promise((resolve) => setTimeout(resolve, PICTURE_RETRY_MS));
    }
    return false;
  }

  async function engage(reason: string, error?: unknown): Promise<void> {
    if (off || disposed) return;
    off = true;
    const viewers = host.views.giveUp();
    for (const viewer of viewers) host.ended(viewer);
    const pictures = await Promise.all(viewers.map(pictured));
    host.log?.('browser-native-view-off', {
      reason,
      ...(error === undefined ? {} : { error: error instanceof Error ? error.message : String(error) }),
      pages: pictures.length,
      pictured: pictures.filter(Boolean).length,
    });
  }

  const processGone = (_event: unknown, { type, reason }: { type: string; reason: string }): void => {
    if (type === 'GPU' && reason !== 'clean-exit') void engage(`gpu-process-${reason}`);
  };
  host.app.on('child-process-gone', processGone);

  return {
    off: (): boolean => off,
    engage,
    /** The page is in a window: it has to draw there. */
    async shown(guest: WebContents): Promise<void> {
      if (off || looked.has(guest)) return;
      looked.add(guest);
      const blank = await isBlank(guest);
      if (guest.isDestroyed()) return;
      if (blank === undefined || !host.views.isShown(guest)) looked.delete(guest);
      else if (blank) await engage('blank');
    },
    dispose(): void {
      disposed = true;
      host.app.off('child-process-gone', processGone);
    },
  };
}

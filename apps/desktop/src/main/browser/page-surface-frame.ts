/** One display frame of a page for the local client: either the native-state
 *  frame a blocking dialog allows, or a sampled image whose geometry is
 *  revalidated after the capture, with a short tolerance for compositor misses. */
import type { WebContents } from 'electron';
import type { DesktopBrowserPageFrame } from '../../shared/contract';
import type { BrowserScreenshotCapture } from './screenshot';
import type { BrowserDisplayTexture } from './display-textures';
import type { BrowserPageSurfaceHost } from './page-surface';
import type { PageSurfaceState } from './page-surface-state';

// Chromium's compositor sometimes rejects one display sample ("UnknownVizError"
// during a large capture); the last good frame is served until STALE_FRAME_MS.
const STALE_FRAME_MS = 3000;
/** A capture that fails while a GPU frame of the new size is on its way waits for it no longer than the pane's own pause
 *  before it asks again. */
const PAINT_WAIT_MS = 250;
const PAGE_CHANGED = 'Browser page changed during capture.';

type FrameMemory = WeakMap<WebContents, { frame: DesktopBrowserPageFrame; zoom: number }>;

export function createPageSurfaceFrame(host: BrowserPageSurfaceHost, state: PageSurfaceState) {
  const {
    images,
    geometryRevisions,
    viewportChanges,
    paneSizes,
    presentedGuests,
    resizeGuest,
    paneSurface,
    documentId,
    presenting,
  } = state;
  const lastFrames: FrameMemory = new WeakMap();
  const lastTextureFrames: FrameMemory = new WeakMap();
  // Only the dialog that prevented a fresh capture can reuse this background.
  const dialogBackgrounds = new WeakMap<object, FrameMemory>();
  const blockingDialog = (guest: WebContents) => {
    const own = host.state.for(guest).pendingDialog;
    if (own) return own;
    const peer = host.dialogOwner?.(guest);
    return peer ? host.state.for(peer).pendingDialog : null;
  };
  const captureFaults = new WeakMap<WebContents, number>();

  const assertPresenting = (sessionId: string, guest: WebContents, token: string, signal?: AbortSignal): void => {
    signal?.throwIfAborted();
    if (!presenting(sessionId, guest, token)) throw new Error(PAGE_CHANGED);
  };
  /** A GPU frame crosses to the client through the compositor, so the document
   *  it belongs to is revalidated once that transfer lands. */
  const sendTexture = async (
    texture: BrowserDisplayTexture,
    sessionId: string,
    guest: WebContents,
    token: string,
    signal?: AbortSignal
  ): Promise<void> => {
    await texture.send(sessionId);
    assertPresenting(sessionId, guest, token, signal);
  };

  /** The native page facts every display frame carries, however its pixels
   *  were read. */
  function frameBase(
    sessionId: string,
    guest: WebContents,
    token: string,
    surface: ReturnType<BrowserPageSurfaceHost['viewport']>,
    texture?: BrowserDisplayTexture
  ) {
    const pane = paneSurface(guest, surface);
    const agent = host.agentPage?.(sessionId);
    const list = host.lists?.describe(guest, 'pane', {
      width: surface.width / surface.zoom,
      height: surface.height / surface.zoom,
    });
    return {
      ...(agent
        ? { agentPage: { tabId: host.state.pageId(agent.guest), turn: agent.turn, paused: agent.paused } }
        : {}),
      documentId: token,
      webContentsId: guest.id,
      url: guest.getURL(),
      title: guest.getTitle(),
      loading: guest.isLoadingMainFrame(),
      canGoBack: guest.navigationHistory.canGoBack(),
      canGoForward: guest.navigationHistory.canGoForward(),
      surfaceWidth: pane.width,
      surfaceHeight: pane.height,
      ...(texture ? { textureId: texture.id } : {}),
      ...(host.tabs ? { tabs: (host.tabs.shown ?? host.tabs.list)(sessionId) } : {}),
      ...host.prompts?.describe(guest),
      ...(list ? { list } : {}),
    };
  }

  async function sample(
    guest: WebContents,
    geometryKey: string,
    pixels: { width: number; height: number },
    signal?: AbortSignal
  ): Promise<BrowserScreenshotCapture> {
    try {
      const shot = await host.capture(guest, geometryKey, pixels, signal);
      captureFaults.delete(guest);
      return shot;
    } catch (error) {
      if (signal?.aborted) throw error;
      if (String((error as Error)?.message || error) === PAGE_CHANGED) throw error;
      const cached = images.get(guest);
      const since = captureFaults.get(guest) ?? Date.now();
      captureFaults.set(guest, since);
      if (!cached || cached.geometryKey !== geometryKey || Date.now() - since > STALE_FRAME_MS) throw error;
      return cached.shot;
    }
  }

  /** The page's pixels while it has no GPU frame of its size, as after a resize: a failed capture is read again once the
   *  frame is painted. */
  async function sampleUntilPainted(
    guest: WebContents,
    geometryKey: string,
    pixels: { width: number; height: number },
    signal?: AbortSignal
  ): Promise<BrowserScreenshotCapture> {
    const painted = host.texturePainted?.(guest);
    try {
      return await sample(guest, geometryKey, pixels, signal);
    } catch (error) {
      if (!painted || signal?.aborted) throw error;
      try {
        await host.cdp.bounded(painted, PAINT_WAIT_MS, 'Browser page paint', signal);
      } catch {
        throw error;
      }
      throw new Error(PAGE_CHANGED);
    }
  }

  /** A synchronous dialog also blocks layout metrics, its own page's and
   *  those of every page sharing its renderer. Present the page entirely
   *  from native state; never wait for the renderer the dialog is blocking. */
  async function blockedDialogFrame(
    sessionId: string,
    guest: WebContents,
    previousId: string,
    previousFrames: FrameMemory,
    useTexture: boolean,
    signal?: AbortSignal
  ): Promise<DesktopBrowserPageFrame> {
    const viewport = host.viewport(guest);
    const token = documentId(guest);
    const dialog = blockingDialog(guest);
    const background = dialog ? dialogBackgrounds.get(dialog)?.get(guest) : undefined;
    const previous = previousFrames.get(guest) ?? background;
    const pane = paneSurface(guest, viewport);
    const cached =
      previous?.frame.documentId === token &&
      previous.zoom === viewport.zoom &&
      previous.frame.surfaceWidth === pane.width &&
      previous.frame.surfaceHeight === pane.height
        ? previous.frame
        : undefined;
    const texture = useTexture ? host.captureTexture?.(guest, token, viewport.pixels) : undefined;
    try {
      if (texture) await sendTexture(texture, sessionId, guest, token, signal);
      return {
        ...frameBase(sessionId, guest, token, viewport, texture),
        frameId:
          texture?.id ?? cached?.frameId ?? `blocked_${token}_${viewport.width}_${viewport.height}_${viewport.zoom}`,
        width: cached?.width ?? viewport.width,
        height: cached?.height ?? viewport.height,
        viewportWidth: cached?.viewportWidth ?? viewport.width,
        viewportHeight: cached?.viewportHeight ?? viewport.height,
        ...(cached && cached.frameId !== previousId && !texture ? { image: cached.image } : {}),
      };
    } finally {
      texture?.release();
    }
  }

  /** Display metadata is a native read, not a page script. In particular, a
   *  display timeout must never terminate an unrelated agent evaluation or
   *  leave subsequent human input behind its execution cleanup fence. */
  async function layoutMetrics(guest: WebContents, debuggerInstance: Electron.Debugger, signal?: AbortSignal) {
    return host.cdp.bounded(
      debuggerInstance.sendCommand('Page.getLayoutMetrics').catch((error) => {
        // A popup's first navigation can replace the renderer target while
        // native metadata is in flight. Discard it like any other old frame.
        if (!guest.isDestroyed() && String(error?.message || error) === 'target closed while handling command') {
          throw new Error(PAGE_CHANGED);
        }
        throw error;
      }) as Promise<{
        cssVisualViewport: { scale: number };
      }>,
      2_000,
      'Browser display viewport',
      signal
    );
  }

  async function liveFrame(
    sessionId: string,
    guest: WebContents,
    previousId: string,
    previousFrames: FrameMemory,
    useTexture: boolean,
    signal?: AbortSignal
  ): Promise<DesktopBrowserPageFrame> {
    const debuggerInstance = await host.cdp.guestDebugger(guest);
    if (viewportChanges.get(guest)) throw new Error(PAGE_CHANGED);
    const token = documentId(guest);
    const nativeViewport = host.viewport(guest);
    const revision = geometryRevisions.get(guest) ?? 0;
    const { pixels } = nativeViewport;
    const geometryKey = `${token}:${revision}:${nativeViewport.width}:${nativeViewport.height}:${nativeViewport.zoom}:${pixels.width}:${pixels.height}:${useTexture}`;
    const texture = useTexture ? host.captureTexture?.(guest, token, pixels) : undefined;
    try {
      const [shot, metrics] = await Promise.all([
        texture
          ? Promise.resolve<BrowserScreenshotCapture>({
              width: texture.width,
              height: texture.height,
              data: '',
              mimeType: 'image/png',
              fullPage: false,
            })
          : (useTexture ? sampleUntilPainted : sample)(guest, geometryKey, pixels, signal),
        layoutMetrics(guest, debuggerInstance, signal),
      ]);
      assertPresenting(sessionId, guest, token);
      const pageScale = metrics.cssVisualViewport?.scale;
      if (!(pageScale > 0 && nativeViewport.zoom > 0)) {
        throw new Error('Browser display viewport is not ready.');
      }
      // CDP clientWidth excludes desktop scrollbars, while the displayed image
      // and input coordinates include them. Native bounds plus page/zoom scale
      // preserve window.innerWidth/innerHeight without executing page script.
      const scale = pageScale * nativeViewport.zoom;
      const viewport = {
        width: Math.ceil(nativeViewport.width / scale - 0.001),
        height: Math.ceil(nativeViewport.height / scale - 0.001),
      };
      const latestViewport = host.viewport(guest);
      if (
        latestViewport.width !== nativeViewport.width ||
        latestViewport.height !== nativeViewport.height ||
        latestViewport.zoom !== nativeViewport.zoom ||
        latestViewport.pixels.width !== pixels.width ||
        latestViewport.pixels.height !== pixels.height ||
        viewportChanges.get(guest) ||
        (geometryRevisions.get(guest) ?? 0) !== revision
      ) {
        throw new Error(PAGE_CHANGED);
      }
      assertPresenting(sessionId, guest, token, signal);
      let image = images.get(guest);
      if (
        !image ||
        image.geometryKey !== geometryKey ||
        image.shot.data !== shot.data ||
        (texture && image.id !== texture.id)
      ) {
        image = {
          shot,
          documentId: token,
          geometryKey,
          id: texture?.id ?? `local_${guest.id}_${Date.now()}_${Math.random().toString(36).slice(2)}`,
        };
        images.set(guest, image);
      }
      const result: DesktopBrowserPageFrame = {
        ...frameBase(sessionId, guest, token, nativeViewport, texture),
        frameId: image.id,
        viewportWidth: viewport.width,
        viewportHeight: viewport.height,
        width: shot.width,
        height: shot.height,
        fault: host.state.for(guest).fault || undefined,
        ...(previousId === image.id || !shot.data ? {} : { image: { mimeType: shot.mimeType, data: shot.data } }),
      };
      if (texture) await sendTexture(texture, sessionId, guest, token, signal);
      if ((geometryRevisions.get(guest) ?? 0) === revision) {
        previousFrames.set(guest, {
          frame: { ...result, ...(texture ? {} : { image: { mimeType: shot.mimeType, data: shot.data } }) },
          zoom: nativeViewport.zoom,
        });
      }
      return result;
    } finally {
      texture?.release();
    }
  }

  /** A natively presented page draws itself; its pane still needs the same
   *  native page facts for chrome and prompts, with no pixels or page read. */
  async function metadata(sessionId: string): Promise<DesktopBrowserPageFrame> {
    const guest = await host.ensureGuest(sessionId, { reveal: false });
    const viewport = host.viewport(guest);
    const token = documentId(guest);
    return {
      ...frameBase(sessionId, guest, token, viewport),
      frameId: `native_${token}`,
      width: viewport.width,
      height: viewport.height,
      viewportWidth: viewport.width,
      viewportHeight: viewport.height,
      fault: host.state.for(guest).fault || undefined,
    };
  }

  function releasePixels(guest: WebContents): void {
    const textureRead = lastTextureFrames.get(guest);
    const software = textureRead?.frame.image ? textureRead : lastFrames.get(guest);
    if (software?.frame.image && !guest.isDestroyed()) {
      const blocking = blockingDialog(guest);
      if (blocking) {
        const backgrounds: FrameMemory = dialogBackgrounds.get(blocking) ?? new WeakMap();
        backgrounds.set(guest, software);
        dialogBackgrounds.set(blocking, backgrounds);
      }
    }
    host.releaseCapture?.(guest);
    state.invalidateGeometry(guest);
    lastTextureFrames.delete(guest);
    lastFrames.delete(guest);
    captureFaults.delete(guest);
  }
  return Object.assign(frame, { metadata, releasePixels });

  async function frame(
    sessionId: string,
    previousId = '',
    signal?: AbortSignal,
    useTexture = false
  ): Promise<DesktopBrowserPageFrame> {
    const previousFrames = useTexture ? lastTextureFrames : lastFrames;
    const guest = await host.ensureGuest(sessionId, { reveal: false });
    signal?.throwIfAborted();
    if (presentedGuests.get(sessionId) !== guest) {
      // Newly selected popup renderers can start with a zero-sized viewport.
      // Give them the pane's geometry before asking for their first pixels;
      // the renderer cannot report a resize until that first frame arrives.
      const size = paneSizes.get(sessionId);
      if (size && host.sizes?.(sessionId, guest) !== false) resizeGuest(guest, size);
      presentedGuests.set(sessionId, guest);
    }
    const blocked = () => Boolean(host.state.for(guest).pendingDialog || host.dialogOwner?.(guest));
    if (blocked()) return blockedDialogFrame(sessionId, guest, previousId, previousFrames, useTexture, signal);
    try {
      return await liveFrame(sessionId, guest, previousId, previousFrames, useTexture, signal);
    } catch (error) {
      // A dialog that opened meanwhile holds the renderer this read waited on
      // (a popup selected as it opens, alerting while parsing): show it.
      if (blocked()) return blockedDialogFrame(sessionId, guest, previousId, previousFrames, useTexture, signal);
      throw error;
    }
  }
}

import type { DesktopBrowserTabControlResult, DesktopRemoteBrowserControl } from '../../shared/contract';
import type { RemoteWebrtcGeometry, RemoteWebrtcResize, RemoteWebrtcVideoLimit } from '../../shared/remote-webrtc';
import { browserLoadId } from './host-state';
import { navigatePage } from './page-surface-control';
import { createSecretInput, isPageInputControl, pageInputGuard } from './remote-input';
import { createRemoteStreamEngine } from './remote-stream-engine';
import {
  type BrowserRemoteControlHost,
  createRemoteStream,
  type RemoteStream,
  type RemoteStreamRequest,
  viewportKey,
} from './remote-stream';
import { controlSessionTab, isSessionTabControl } from './tabs-close-result';
import { normalizePageUrl } from './url-policy';

/** A subscription not renewed within this window ends the stream. */
const STREAM_EXPIRY_MS = 4_000;

type RemoteControl = Exclude<DesktopRemoteBrowserControl, { type: 'answer-dialog' }>;

export interface BrowserRemoteControlOptions {
  /** The streamed page's document or locked geometry changed, or its stream
   *  ended (the new state is read with `streamedPage`). */
  onStreamedPageChanged?(sessionId: string): void;
}

export function createBrowserRemoteControl(
  host: BrowserRemoteControlHost,
  { onStreamedPageChanged }: BrowserRemoteControlOptions = {}
) {
  const { state, urlPolicy, ensureGuest, assertResolvedUrlAllowed } = host;
  /** The document last framed per session: a frame of another one is a navigation. */
  const framedDocument = new Map<string, string>();
  // A geometry lock (start, widen, unfit, PC-side resize) and a frame of a new
  // document are reported from the engine's own calls.
  const engineHost: BrowserRemoteControlHost = onStreamedPageChanged
    ? {
        ...host,
        geometryChanged: (sessionId, geometry) => {
          host.geometryChanged?.(sessionId, geometry);
          onStreamedPageChanged(sessionId);
        },
        publishFrame: (frame) => {
          if (framedDocument.get(frame.sessionId) !== frame.documentId) {
            framedDocument.set(frame.sessionId, frame.documentId);
            onStreamedPageChanged(frame.sessionId);
          }
          return host.publishFrame(frame);
        },
      }
    : host;
  const streams = new Map<string, RemoteStream>();
  /** A stopped stream's teardown (screencast stop, pane restore) per session,
   *  until it settles: the session's next stream waits for it, so a stale
   *  restore can never undo the viewport a newer stream applied. */
  const teardowns = new Map<string, Promise<void>>();
  const { publishFacts, react, setVideo, focusOf, check, reconcile, unfit, release, forgetGeometry } =
    createRemoteStreamEngine(engineHost, streams);
  const dispatchSecret = createSecretInput(focusOf);

  /** Nobody streams this session any more: stop composing frames for it. */
  function stopStream(sessionId: string): void {
    const stream = streams.get(sessionId);
    if (!stream) return;
    streams.delete(sessionId);
    clearTimeout(stream.expiry);
    clearInterval(stream.watch);
    if (stream.publishTimer) clearTimeout(stream.publishTimer);
    stream.pending = null;
    // An explicit stop and a lapsed lease alike hand the page back to its pane.
    stream.viewport = null;
    const teardown = release(sessionId, stream).finally(() => {
      if (teardowns.get(sessionId) === teardown) teardowns.delete(sessionId);
    });
    teardowns.set(sessionId, teardown);
    framedDocument.delete(sessionId);
    host.geometryChanged?.(sessionId, null);
    host.viewerChanged?.(sessionId, false);
    onStreamedPageChanged?.(sessionId);
  }

  function armExpiry(sessionId: string, stream: RemoteStream): void {
    clearTimeout(stream.expiry);
    stream.expiry = setTimeout(() => stopStream(sessionId), STREAM_EXPIRY_MS);
    // Presence is a display hint; it must never keep the process awake.
    stream.expiry.unref?.();
  }

  /** Start or renew (options) or stop (null) streaming a session's page. */
  async function remoteBrowserStream(sessionId: string, options: RemoteStreamRequest | null): Promise<void> {
    if (!options) {
      stopStream(sessionId);
      return;
    }
    let stream = streams.get(sessionId);
    if (!stream) {
      // Starts only once the session's previous stream has handed its page back.
      stream = createRemoteStream(
        { maxWidth: options.maxWidth, maxHeight: options.maxHeight },
        teardowns.get(sessionId) ?? Promise.resolve(),
        (created) => void check(sessionId, created)
      );
      streams.set(sessionId, stream);
      host.viewerChanged?.(sessionId, true);
    }
    if (options.fit) {
      if (stream.layout === 'undecided') {
        stream.layout = 'takeover';
        stream.fitFailed = false;
        stream.viewport = options.fit;
      }
    } else if (stream.layout === 'takeover') {
      stream.layout = 'undecided';
      stream.fitFailed = false;
      dropFit(sessionId, stream);
    }
    // The frame bound is the one the stream started with: a renewal (the
    // keyboard, a rotation) never restarts the capture or changes its size.
    armExpiry(sessionId, stream);
    setVideo(stream, options.video ?? null);
    // The page's facts go first: starting the screencast may wait on the page.
    publishFacts(sessionId, stream);
    await reconcile(sessionId, stream);
  }

  /** Drop the stream's fit: the fitted page gets its own metrics and zoom
   *  back (no reload), and the next sync captures it as it is. */
  function dropFit(sessionId: string, stream: RemoteStream): void {
    stream.viewport = null;
    unfit(sessionId, stream);
  }

  async function resize(sessionId: string, request: RemoteWebrtcResize): Promise<void> {
    const stream = streams.get(sessionId);
    if (!stream) return;
    stream.layout = 'explicit';
    stream.fitFailed = false;
    if (request.mode === 'fit-client') {
      const viewport = {
        width: request.cssWidth,
        height: request.cssHeight,
        deviceScaleFactor: request.deviceScaleFactor,
      };
      if (stream.viewport && viewportKey(stream.viewport) === viewportKey(viewport)) return;
      stream.viewport = viewport;
    } else {
      if (!stream.viewport) return;
      // Explicitly back to the page's own geometry, without a reload.
      dropFit(sessionId, stream);
    }
    await reconcile(sessionId, stream);
  }

  /** A WebRTC viewer's video limit: when it exceeds the frame bound the
   *  stream started with, the capture widens to it and the next frame locks a
   *  new geometry generation (JPEG frames grow with it). Never shrinks. */
  function widenVideo(sessionId: string, limit: RemoteWebrtcVideoLimit): void {
    const stream = streams.get(sessionId);
    if (!stream) return;
    const maxWidth = Math.max(stream.options.maxWidth, limit.maxWidth);
    const maxHeight = Math.max(stream.options.maxHeight, limit.maxHeight);
    if (maxWidth === stream.options.maxWidth && maxHeight === stream.options.maxHeight) return;
    stream.options = { maxWidth, maxHeight };
    stream.geometry = null;
    void reconcile(sessionId, stream);
  }

  /** The session's streamed page as WebRTC sees it (document and locked
   *  geometry), or null while no client streams the session. */
  function streamedPage(
    sessionId: string
  ): { documentId: string | null; geometry: RemoteWebrtcGeometry | null } | null {
    const stream = streams.get(sessionId);
    if (!stream) return null;
    const guest = host.currentGuest(sessionId);
    return {
      documentId: guest && !guest.isDestroyed() ? browserLoadId(state, guest) : null,
      geometry: stream.geometry?.geometry ?? null,
    };
  }

  /** A dialog answer is not taken here: it goes the local pane's answer path. */
  async function remoteBrowserControl(
    sessionId: string,
    control: RemoteControl,
    signal?: AbortSignal
  ): Promise<DesktopBrowserTabControlResult | void> {
    // The client's own viewport is presentation: the page keeps its geometry
    // (keyboard, rotation and pane size never re-lay it out). Only an explicit
    // resize-request changes it.
    if (control.type === 'viewport') return;
    if (isSessionTabControl(control)) {
      // A panel that opens for an address may still be making its first page: the tab takes that one.
      if (control.type === 'new-tab') await ensureGuest(sessionId, { reveal: false, user: true });
      const result = await controlSessionTab(host.tabs, sessionId, control);
      const stream = streams.get(sessionId);
      if (stream) void check(sessionId, stream);
      return result;
    }
    const guest = await ensureGuest(sessionId, { reveal: false, user: control.type === 'navigate' });
    const hover = control.type === 'pointer' && control.phase === 'mouseMoved' && control.buttons === 0;
    const takeOver = async () => {
      await host.cdp.stopDriving?.(guest, signal);
      host.onUserControl?.(guest, control.type !== 'wheel');
    };
    if (isPageInputControl(control)) {
      // Input for a document the page already left takes nothing over.
      const assertCurrent = pageInputGuard(state, host, sessionId, guest, control.documentId);
      assertCurrent();
      if (!hover) await takeOver();
      const dispatch = () => {
        assertCurrent();
        return host.dispatchPageInput(guest, control, assertCurrent, signal);
      };
      await dispatchSecret(guest, control, dispatch, signal);
      return;
    }
    await takeOver();
    state.invalidateInteraction(guest);
    // A person on the paired client navigates the same way as at the pane.
    if (control.type === 'navigate') {
      const url = normalizePageUrl(control.url, urlPolicy);
      await assertResolvedUrlAllowed(url, true);
      navigatePage(host, guest, { type: 'navigate', url });
      return;
    }
    navigatePage(host, guest, control);
  }

  /** releaseViewer: the session is gone, so its stream stops. */
  return {
    remoteBrowserStream,
    remoteBrowserControl,
    /** The person at a paired client did something to the session's page. */
    viewerActed(sessionId: string): void {
      const stream = streams.get(sessionId);
      if (stream) react(stream);
    },
    releaseViewer: stopStream,
    /** The session is deleted: a restarted session of the same id never reuses a generation a viewer saw. */
    forgetGeometry,
    resize,
    streamedPage,
    widenVideo,
  };
}

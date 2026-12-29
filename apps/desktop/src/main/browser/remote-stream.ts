import type { WebContents } from 'electron';

import type {
  DesktopBrowserPageControl,
  DesktopBrowserPageDialog,
  DesktopBrowserPageList,
  DesktopRemoteBrowserStreamFrame,
  DesktopRemoteBrowserStreamOptions,
  DesktopRemoteBrowserViewport,
} from '../../shared/contract';
import type { RemoteWebrtcGeometry } from '../../shared/remote-webrtc';
import type { DesktopRemoteBrowserFocusedField } from '../../shared/contract-browser';
import type { BrowserGuestCdp } from './cdp';
import type { RemoteLockedGeometry } from './remote-geometry';
import type { CapturePace } from './remote-capture-pace';
import type { BrowserGuestStateStore } from './host-state';
import type { BrowserLeaveConfirmation } from './leave-confirmation';
import type { BrowserRemoteDrive } from './remote-drive';
import type { SessionTabStrip } from './tabs-close-result';
import type { BrowserUrlPolicy } from './url-policy';

export interface BrowserRemoteControlHost {
  state: BrowserGuestStateStore;
  cdp: Pick<BrowserGuestCdp, 'bounded' | 'call' | 'guestDebugger' | 'waitForIdle' | 'waitForInitialDocument'> &
    Partial<Pick<BrowserGuestCdp, 'stopDriving' | 'waitForWebAuthn'>>;
  urlPolicy: BrowserUrlPolicy;
  ensureGuest(sessionId: string, options?: { reveal?: boolean; user?: boolean }): Promise<WebContents>;
  /** The page the session currently shows, or null when it has none. */
  currentGuest(sessionId: string): WebContents | null;
  /** A paired client started or stopped streaming this session; the display
   *  client keeps a watched guest where Chromium still composes frames. */
  viewerChanged?(sessionId: string, active: boolean): void;
  /** A person at a paired client uses the page; `acts`: more than scrolling it. */
  onUserControl?(guest: WebContents, acts: boolean): void;
  /** Runs a person's request that may leave the page (see leave-confirmation). */
  leave?: Pick<BrowserLeaveConfirmation, 'request'>;
  /** The dialog a view of this page offers, as the local pane shows it; the
   *  client answers it through the pane's own answer path. */
  dialog?(guest: WebContents): DesktopBrowserPageDialog | undefined;
  /** The page's open list, as the local pane shows it. */
  list?(guest: WebContents, viewport: { width: number; height: number }): DesktopBrowserPageList | undefined;
  assertResolvedUrlAllowed(url: string, pageGenerated: boolean): Promise<void>;
  /** The local pane's CDP input dispatch, under the caller's document guard. */
  dispatchPageInput(
    guest: WebContents,
    input: DesktopBrowserPageControl,
    assertCurrent: () => void,
    signal?: AbortSignal
  ): Promise<void>;
  /** Hands one frame to the service, which paces it per client. */
  publishFrame(frame: DesktopRemoteBrowserStreamFrame): Promise<void>;
  /** The stream locked a new geometry generation (start, PC-side change, or
   *  an explicit resize); null once the stream ended. */
  geometryChanged?(sessionId: string, geometry: RemoteWebrtcGeometry | null): void;
  /** Every captured picture of the current document at the locked geometry,
   *  for the WebRTC sender (latest-only on its side). True while a WebRTC
   *  viewer's video is made of them. */
  captured?(sessionId: string, picture: RemoteCapturedPicture): boolean | undefined;
  /** Renders a streamed page at the client's explicitly requested viewport,
   *  and restores the pane's. */
  drive?: Pick<BrowserRemoteDrive, 'apply' | 'restore' | 'zoomFor'>;
  /** The session's tab strip, the very one the local pane shows and drives. */
  tabs?: SessionTabStrip;
}

export interface RemoteCapturedPicture {
  documentId: string;
  geometry: RemoteWebrtcGeometry;
  mimeType: 'image/jpeg';
  data: string;
}

/** Pictures a phone is shown as they are, over the traffic of its conversation: 12 a second. */
const JPEG_INTERVAL_MS = 84;

/** What the videos made of a page ask of its capture, as this PC's load allows (`video` of a `host/browser/viewFrames` request). */
export interface RemoteVideoCapture {
  /** Between two pictures. */
  intervalMs: number;
  /** Few pixels while the page moves, every one once it rests. */
  light: boolean;
}

/** The shortest time between two published pictures. */
export const captureInterval = ({ video }: { video: RemoteVideoCapture | null }): number =>
  video?.intervalMs ?? JPEG_INTERVAL_MS;

/** What the page is streamed for: without `video`, for phones shown its pictures as they are. */
export type RemoteStreamRequest = DesktopRemoteBrowserStreamOptions & { video?: RemoteVideoCapture };

/** Follows guest, tab and document changes while streaming. */
const STREAM_WATCH_MS = 150;

export interface PictureView {
  size: { width: number; height: number };
  viewport: { width: number; height: number };
}

export interface ScreencastRun {
  guest: WebContents;
  port: Electron.Debugger;
  documentId: string;
  /** The documents the page had shown when the run began: a navigation only begun keeps the one shown under its new `documentId`. */
  commits: number;
  size: string;
  /** The fit the page was sent when the run began, and whether it held: only then its pictures are of the settled layout. */
  fit: StreamFit | null;
  fitted: boolean;
  listener(event: unknown, method: string, params: Record<string, unknown>, cdpSession?: string): void;
  /** This run's latest image: its size and the CSS viewport it depicted.
   *  Only it may be described — never an image of another page, document
   *  or size. */
  view: PictureView | null;
  detachGuest(): void;
  firstFrameTimer: ReturnType<typeof setTimeout> | null;
  /** Start the run's screencast; Chromium then counts no frame as unacknowledged. */
  start(): Promise<unknown>;
  /** The bound of a picture that leaves out the pixels the page was zoomed for; null when it was not. */
  light: PictureView['size'] | null;
  /** The screencast is started for every pixel. */
  whole: boolean;
  pace: CapturePace;
  /** A WebRTC viewer's video is made of every picture, not only of those published. */
  video: boolean;
  /** The page's newest frame as Chromium sent it. */
  seen: string;
  /** A restart made Chromium send the page again: the next frame may show nothing new. */
  refreshed: boolean;
  /** Asks the page which field has the focus (remote-field.ts). */
  readField(): void;
}

/** A page fitted to a stream's viewport. */
export interface StreamFit {
  guest: WebContents;
  documentId: string;
  commits: number;
  key: string;
  /** The page answered: it is laid out that way. */
  confirmed: boolean;
  /** Settles, and never rejects, when the page answered. */
  answered: Promise<void>;
}

export interface RemoteStream {
  options: DesktopRemoteBrowserStreamOptions;
  seq: number;
  run: ScreencastRun | null;
  /** frameSignature of the last frame queued. */
  signature: string;
  checking: boolean;
  work: Promise<void>;
  expiry: ReturnType<typeof setTimeout>;
  watch: ReturnType<typeof setInterval>;
  pending: DesktopRemoteBrowserStreamFrame | null;
  lastPublishedAt: number;
  /** What the videos made of the pictures ask for; null while there is none. */
  video: RemoteVideoCapture | null;
  /** The page reacts to the viewer's own input until then: its frames are acknowledged at once. */
  reactingUntil: number;
  publishTimer: ReturnType<typeof setTimeout> | null;
  publishing: boolean;
  /** The viewport the page is fitted to — a take-over's `fit`, or an explicit
   *  fit-client `resize-request`; null keeps the page's own geometry. */
  viewport: DesktopRemoteBrowserViewport | null;
  /** `undecided`: the page as it is, a take-over's `fit` may still apply; `takeover`: its fit holds until the last
   *  take-over leaves; `explicit`: the person's resize, kept for the stream's life. */
  layout: 'undecided' | 'takeover' | 'explicit';
  /** The fit the layout asked for could not be applied: the page keeps its
   *  own geometry, and frames say so (`fitFailed`) until the layout changes. */
  fitFailed: boolean;
  /** The page this stream drives, from the moment the fit is sent until it is given back (remote-guest-drive.ts). */
  fit: StreamFit | null;
  /** The locked geometry; null until the page's first frame described it. */
  geometry: RemoteLockedGeometry | null;
  /** The focused field of document `documentId`, as the page last said; null before it did. */
  field: { documentId: string; focused: DesktopRemoteBrowserFocusedField } | null;
}

export const viewportKey = (viewport: DesktopRemoteBrowserViewport): string =>
  `${viewport.width}x${viewport.height}@${viewport.deviceScaleFactor}`;

/** The frame bound the stream started with, plus an explicitly driven
 *  viewport: a change to either restarts the screencast. Renewals keep the
 *  bound they started with, and the client's own viewport never drives. */
export const sizeKey = (stream: Pick<RemoteStream, 'options' | 'viewport'>): string =>
  `${stream.options.maxWidth}x${stream.options.maxHeight}${stream.viewport ? `:${viewportKey(stream.viewport)}` : ''}`;

/** Whether the page's reaction to the viewer is captured without holding any paint back. At a video's rate the next picture is due so
 *  soon that all the paints between two of them would only be captured to be thrown away. */
export const reactsAtOnce = (stream: Pick<RemoteStream, 'video' | 'reactingUntil'>): boolean =>
  !stream.video && Date.now() < stream.reactingUntil;

/** A fresh stream: `work` is what it must wait for, `onWatch` runs on every watch tick. */
export function createRemoteStream(
  options: DesktopRemoteBrowserStreamOptions,
  work: Promise<void>,
  onWatch: (stream: RemoteStream) => void
): RemoteStream {
  const created: RemoteStream = {
    options,
    seq: 0,
    run: null,
    signature: '',
    checking: false,
    work,
    expiry: setTimeout(() => undefined, 0),
    watch: setInterval(() => onWatch(created), STREAM_WATCH_MS),
    pending: null,
    lastPublishedAt: Number.NEGATIVE_INFINITY,
    video: null,
    reactingUntil: Number.NEGATIVE_INFINITY,
    publishTimer: null,
    publishing: false,
    viewport: null,
    layout: 'undecided',
    fitFailed: false,
    fit: null,
    geometry: null,
    field: null,
  };
  created.watch.unref?.();
  return created;
}

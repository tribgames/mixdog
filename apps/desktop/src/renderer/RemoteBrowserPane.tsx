import { ExternalLink, KeyRound, Link2, ZoomIn, ZoomOut } from 'lucide-react';
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type Dispatch,
  type RefObject,
  type SetStateAction,
  useSyncExternalStore,
} from 'react';

import type { DesktopRemoteBrowserControl } from '../shared/contract';
import { remoteBrowserDriveViewport, remoteBrowserImagePoint } from '../shared/remote-browser';
import { useCompositionFinisher } from './remote-composition';
import { remoteBrowserInputOrdered, remoteWebrtcHost } from './remote-webrtc-bridge';
import { remotePinchMaxZoom } from './remote-view-zoom';
import { useNarrowToolbar, useRemoteFrameZoom, useRemoteView, type RemoteZoom } from './remote-browser-view';
import { useRemoteWebrtc } from './use-remote-webrtc';
import { useBrowserCredentials, useHistorySuggestions } from './browser-pane-hooks';
import { BrowserImportDialog } from './BrowserImportDialog';
import { BrowserPageList } from './BrowserPageList';
import { BrowserPagePrompts } from './BrowserPagePrompts';
import { BrowserTabStrip } from './BrowserTabStrip';
import { requestPaneDockClose, type DockAction } from './pane-dock-chrome';
import { useMobileRemoteSurface } from './mobile-surface';
import { BROWSER_TYPING_LOST, browserInputNotice } from '../shared/browser-input-policy';
import { normalizeAddressInput } from './browser-address';
import { onBrowserImportRequested, onBrowserPageAddressTaken } from './browser-page-request';
import { isLoopbackWebUrl } from './remote-external-link';
import { backWithinLayer, followHistoryBack } from './mobile-back';
import { RemoteWebPage, WebPageNotice } from './RemoteWebPage';
import { useRemoteWebPage, useRemoteWebPageTabs } from './use-remote-web-page';
import { createRemoteBrowserInputQueue } from './remote-browser-input';
import { createRemoteBrowserInputClient, type RemoteInputFrame } from './remote-browser-input-client';
import { createPhoneTouchController, createRemoteTouchController } from './remote-browser-touch';
import { type PageTypingField, useBrowserPageInput } from './use-browser-page-input';
import {
  REMOTE_CONNECTION_READY_EVENT,
  STREAM_RENEW_MS,
  useRemoteBrowserStream,
  type StreamFrameMeta,
} from './use-remote-browser-stream';
import { useRemoteBrowserTabs } from './use-remote-browser-tabs';
import { browserTakeoverCovers, browserTakeoverRequest, onBrowserTakeoverChange } from './browser-takeover-input';
import { useLoginTakeover } from './browser-takeover-state';
import { sheetHoldsBrowserSurface } from './surface-slots';
import { SHEET_BACK_EVENT } from './touch-gestures';
import { stepZoom } from './zoom-range';
import { useZoomBarVisible, zoomBarAction } from './zoom-bar-pref';
import { t } from './i18n';
import type { BrowserPaneProps } from './BrowserPane.lazy';
import {
  RemoteAddressForm,
  RemoteBrowserContent,
  RemoteKeyboardBar,
  RemoteNavButtons,
  RemotePhoneHeader,
  RemoteTakeoverRow,
  RemoteToolbarActions,
  type RemoteTouch,
  type TouchDot,
} from './RemoteBrowserChrome';

/** The view's side of touch, read per gesture: the phone's viewport, or the
 *  desktop pane's fitted zoom (which also pans only when zoomed in, and fits
 *  back on a double tap). */
type TouchView = {
  pinch(scale: number, x: number, y: number, dx: number, dy: number): void;
  pan(dx: number, dy: number): void;
  panning(): boolean;
  fitted(): boolean;
  fit(): void;
  /** The phone's double tap at client point (x, y): zoom in about it, or back out. */
  toggle(x: number, y: number): void;
  press(): void;
};

function useRemoteTouch({
  phone,
  client,
  frameRef,
  imageRef,
  contentRef,
  setTouchDot,
  tapRef,
  gestureRef,
}: {
  phone: boolean;
  client: ReturnType<typeof createRemoteBrowserInputClient>;
  frameRef: RefObject<RemoteInputFrame | null>;
  imageRef: RefObject<HTMLElement | null>;
  contentRef: RefObject<HTMLDivElement | null>;
  setTouchDot: Dispatch<SetStateAction<TouchDot | null>>;
  /** Called after each tap that reached the page. */
  tapRef: RefObject<() => void>;
  /** The view's side and the pre-press hook (composition), read per gesture. */
  gestureRef: RefObject<TouchView>;
}): RemoteTouch {
  /** Client pixel → page CSS pixel through the (possibly zoomed) image box. */
  const viewportPoint = useCallback(
    (clientX: number, clientY: number) => {
      const picture = frameRef.current;
      const bounds = imageRef.current?.getBoundingClientRect();
      if (!picture || !bounds) return null;
      const pixel = remoteBrowserImagePoint(bounds, picture, { x: clientX, y: clientY });
      return pixel
        ? {
            x: (pixel.x * picture.viewportWidth) / picture.width,
            y: (pixel.y * picture.viewportHeight) / picture.height,
          }
        : null;
    },
    [frameRef, imageRef]
  );
  return useMemo(() => {
    let dotTimer = 0;
    const dot = (x: number, y: number, size?: number) => {
      const box = contentRef.current?.getBoundingClientRect();
      setTouchDot({ x: x - (box?.left ?? 0), y: y - (box?.top ?? 0), size, key: Date.now() + Math.random() });
      window.clearTimeout(dotTimer);
      dotTimer = window.setTimeout(() => setTouchDot(null), TOUCH_INDICATOR_MS);
    };
    const pageDelta = (dx: number, dy: number) => {
      const picture = frameRef.current;
      const bounds = imageRef.current?.getBoundingClientRect();
      if (!picture || !bounds || !(picture.width > 0) || !(picture.height > 0)) return { x: 0, y: 0 };
      const scale = Math.min(bounds.width / picture.width, bounds.height / picture.height);
      return {
        x: (dx * picture.viewportWidth) / (picture.width * scale),
        y: (dy * picture.viewportHeight) / (picture.height * scale),
      };
    };
    const shared = {
      page: viewportPoint,
      pageDelta,
      send: (action: Parameters<typeof client.fire>[0]) => client.fire(action),
      tapped: () => tapRef.current(),
      press: () => gestureRef.current.press(),
      pinch: (scale: number, x: number, y: number, dx: number, dy: number) =>
        gestureRef.current.pinch(scale, x, y, dx, dy),
      pan: (dx: number, dy: number) => gestureRef.current.pan(dx, dy),
    };
    if (!phone) {
      return createRemoteTouchController({
        ...shared,
        fitted: () => gestureRef.current.fitted(),
        fit: () => gestureRef.current.fit(),
        panning: () => gestureRef.current.panning(),
        indicator: (x, y) => dot(x, y),
      });
    }
    return createPhoneTouchController({
      ...shared,
      panning: () => gestureRef.current.panning(),
      zoomToggle: (x, y) => gestureRef.current.toggle(x, y),
      screen: () => ({ width: window.innerWidth, height: window.innerHeight }),
      indicator: (x, y, radius) => dot(x, y, radius * 2),
    });
  }, [phone, client, viewportPoint, frameRef, imageRef, contentRef, setTouchDot, tapRef, gestureRef]);
}

const noFinish = () => {};

/** Human input to the streamed page: one ordered queue to the host, the
 *  keyboard/mouse client, page shortcuts, and touch on the frame image. */
function useRemotePageInput({
  phone,
  api,
  active,
  ownerSessionId,
  setActionFailure,
  frameRef,
  imageRef,
  keyboardRef,
  secretFieldRef,
  contentRef,
  addressRef,
  zoomRef,
  setTouchDot,
  tapRef,
  gestureRef,
  routeRef,
}: {
  tapRef: RefObject<() => void>;
  gestureRef: RefObject<TouchView>;
  /** Phone touch (the shared gesture layer) or the desktop pane's. */
  phone: boolean;
  /** Page input's owner (WebRTC channel or relay queue); null: the queue. */
  routeRef: RefObject<((control: DesktopRemoteBrowserControl) => Promise<void>) | null>;
  api: typeof window.mixdogDesktop;
  active: boolean;
  ownerSessionId: string;
  setActionFailure: Dispatch<SetStateAction<string>>;
  frameRef: RefObject<RemoteInputFrame | null>;
  imageRef: RefObject<HTMLElement | null>;
  keyboardRef: RefObject<PageTypingField | null>;
  /** The page field a secret is typed for now (use-typing-line.ts). */
  secretFieldRef: RefObject<string | null | undefined>;
  contentRef: RefObject<HTMLDivElement | null>;
  addressRef: RefObject<HTMLInputElement | null>;
  /** The view's zoom, read when a shortcut asks for it. */
  zoomRef: RefObject<RemoteZoom | null>;
  setTouchDot: Dispatch<SetStateAction<TouchDot | null>>;
}) {
  /** Text that reached no page says so, unless what stopped it was told already. */
  const typingLost = useCallback(
    (input: { type: string; text?: string }) => {
      if ((input.type === 'text' || input.type === 'composition-end') && input.text)
        setActionFailure((told) => told || BROWSER_TYPING_LOST);
    },
    [setActionFailure]
  );
  const inputQueue = useMemo(
    () =>
      createRemoteBrowserInputQueue({
        send: async (input, order) => {
          // A host serving ordered input takes each control as it comes.
          if (order && remoteWebrtcHost(api) && api.remoteBrowserControlOrdered)
            await api.remoteBrowserControlOrdered(ownerSessionId, input, order);
          else await api?.remoteBrowserControl?.(ownerSessionId, input);
        },
        pipelined: () => remoteBrowserInputOrdered(api),
        failure: (message) => setActionFailure(browserInputNotice(message)),
        settled: () => {},
        lost: typingLost,
      }),
    [api, ownerSessionId, setActionFailure, typingLost]
  );
  const shortcutRef = useRef((_name: string) => {});
  shortcutRef.current = (name) => {
    const zoom = zoomRef.current;
    if (name === 'address') addressRef.current?.focus();
    else if (!zoom) return;
    else if (name === 'zoom-in') zoom.set(stepZoom(zoom.level, 1, zoom.range));
    else if (name === 'zoom-out') zoom.set(stepZoom(zoom.level, -1, zoom.range));
    else if (name === 'zoom-reset') zoom.reset();
  };
  const client = useMemo(
    () =>
      createRemoteBrowserInputClient({
        frame: () => frameRef.current,
        send: (input) => {
          setActionFailure('');
          return routeRef.current ? routeRef.current(input) : inputQueue.enqueue(input);
        },
        pipelined: () => remoteBrowserInputOrdered(api),
        failure: (message) => setActionFailure(browserInputNotice(message)),
        secretField: () => secretFieldRef.current,
        lost: typingLost,
        shortcut: (name) => shortcutRef.current(name),
      }),
    [api, inputQueue, frameRef, setActionFailure, routeRef, secretFieldRef, typingLost]
  );
  // The phone's typing bar sends at once (what is typed stays in the bar until
  // send), so no half-typed syllable ever needs finishing before a touch; the
  // desktop's bar types live and does.
  const pageInput = useBrowserPageInput(client, imageRef, keyboardRef, { sendAtOnce: phone });
  const composition = useCompositionFinisher(pageInput, keyboardRef);
  const input = phone ? pageInput : composition.handlers;
  const finishComposition = phone ? noFinish : composition.finish;
  const inputRef = useRef(input);
  inputRef.current = input;

  const touch = useRemoteTouch({
    client,
    frameRef,
    phone,
    imageRef,
    contentRef,
    setTouchDot,
    tapRef,
    gestureRef,
  });

  const dropTouch = useCallback(() => {
    touch.dispose();
    client.flush();
  }, [touch, client]);
  // Declared before the queue effect so an unmount releases a held press
  // (and flushes coalesced motion) before the queue stops accepting input.
  useEffect(() => dropTouch, [dropTouch]);
  const touchLost = useCallback(
    (pointerId: number) => {
      touch.cancel(pointerId);
      client.flush();
    },
    [touch, client]
  );
  useEffect(() => {
    if (!phone) return undefined;
    const hidden = () => {
      if (document.visibilityState === 'hidden') dropTouch();
    };
    window.addEventListener('blur', dropTouch);
    document.addEventListener('visibilitychange', hidden);
    return () => {
      window.removeEventListener('blur', dropTouch);
      document.removeEventListener('visibilitychange', hidden);
    };
  }, [phone, dropTouch]);
  useEffect(() => {
    if (active) inputQueue.activate();
    else inputQueue.dispose();
    return () => inputQueue.dispose();
  }, [active, inputQueue]);

  const resetDocumentInput = useCallback(() => {
    inputQueue.reset();
    client.reset();
    touch.dispose();
    inputRef.current?.onPointerCancel();
  }, [inputQueue, client, touch]);
  return {
    inputQueue,
    settle: client.settle,
    input,
    touch,
    touchLost: phone ? touchLost : undefined,
    resetDocumentInput,
    finishComposition,
  };
}

/** The pane's tab strip actions on top of the host's tabs. */
function useRemoteDockTabs({
  setAddress,
  addressRef,
  closeDock,
  borrowed,
  ...options
}: Parameters<typeof useRemoteBrowserTabs>[0] & {
  setAddress: Dispatch<SetStateAction<string>>;
  addressRef: RefObject<HTMLInputElement | null>;
  closeDock(): void;
  /** The panel shows another session's page: a tab ✕ only dismisses it. */
  borrowed: boolean;
}) {
  const { sessionTabsSupported, closeTab, createSessionTab, closeSessionTab, ...remoteTabs } =
    useRemoteBrowserTabs(options);
  const { tabs, tabsSupported, setNewTab } = remoteTabs;

  // Closing the only tab closes the side panel; the host keeps its page.
  const closeDockTab = async (id: string) => {
    if (borrowed) closeDock();
    else if (sessionTabsSupported) {
      // Like the PC pane, the panel closes with the last tab, but that is the
      // host's count after the close: the strip may be stale, and the PC may
      // have added or closed a tab meanwhile.
      const reply = await closeSessionTab(id);
      if (reply?.remainingTabs === 0) closeDock();
    } else if (tabs.length < 2) closeDock();
    else await closeTab(id);
  };
  /** "+" on a main-workspace strip: the address field opens the new tab. */
  const addressNewTab = async () => {
    setNewTab(true);
    setAddress('');
    addressRef.current?.focus();
  };
  // A conversation's "+" opens a tab in its own browser (host-supported only).
  let createStripTab: (() => Promise<void>) | undefined;
  if (tabsSupported) createStripTab = addressNewTab;
  else if (sessionTabsSupported) {
    createStripTab = async () => {
      if ((await createSessionTab()) !== null) {
        setAddress('');
        addressRef.current?.focus();
      }
    };
  }
  /** Opens `url` beside the page that is shown; false where the host has no tabs of a kind. */
  const openBeside = (url: string, navigate: (url: string) => void): boolean => {
    if (tabsSupported) void remoteTabs.openTab(url);
    else if (sessionTabsSupported) void createSessionTab().then((made) => made && navigate(url));
    else return false;
    return true;
  };
  return { ...remoteTabs, closeDockTab, addressNewTab, createStripTab, openBeside };
}

type MoreActionOptions = {
  api: typeof window.mixdogDesktop;
  phone: boolean;
  narrow: boolean;
  zoom: RemoteZoom;
  externalUrl: string;
  openImport(): void;
  /** A host that locks the page geometry: fit it to this screen, or back to
   *  its own size, only on this explicit choice. */
  fitPage: { fitted: boolean; toggle(): void } | null;
  /** The way from the picture to a page the phone draws itself, where there is one. */
  toPage: (() => void) | null;
};

/** Stored logins for the page, refreshed whenever a page finishes loading,
 *  as the first entries of the ⋯ menu. */
function useRemoteMoreActions({
  ownerSessionId,
  active,
  frame,
  ...options
}: MoreActionOptions & { ownerSessionId: string; active: boolean; frame: StreamFrameMeta | null }): DockAction[] {
  const {
    credentialBusy,
    credentialStatus,
    credentialSuggestions,
    fillStoredCredential,
    refreshCredentialSuggestions,
  } = useBrowserCredentials(options.api, ownerSessionId);
  // biome-ignore lint/correctness/useExhaustiveDependencies: the page's address and loading state are the triggers; the body only asks the host.
  useEffect(() => {
    if (active && frame && !frame.loading) refreshCredentialSuggestions();
  }, [active, frame?.url, frame?.loading, refreshCredentialSuggestions]);
  useZoomBarVisible();
  return remoteBrowserMoreActions({
    ...options,
    credentials: { credentialBusy, credentialStatus, credentialSuggestions, fillStoredCredential },
  });
}

/** The ⋯ menu's switch between the PC's browser and a page the phone draws itself. */
function pcBrowserAction(checked: boolean, onSelect: () => void): DockAction {
  return { id: 'pc-browser', label: t('View in PC browser'), checked, checkbox: true, onSelect };
}

/** The ⋯ menu: the page's switch, stored-credential fills, then the surface's extras. */
function remoteBrowserMoreActions({
  api,
  credentials: { credentialBusy, credentialStatus, credentialSuggestions, fillStoredCredential },
  phone,
  narrow,
  zoom,
  externalUrl,
  openImport,
  fitPage,
  toPage,
}: MoreActionOptions & {
  credentials: Pick<
    ReturnType<typeof useBrowserCredentials>,
    'credentialBusy' | 'credentialStatus' | 'credentialSuggestions' | 'fillStoredCredential'
  >;
}): DockAction[] {
  let credentialLabel = t('Fill with stored credentials');
  if (credentialStatus === 'success') credentialLabel = t('Filled stored credentials');
  else if (credentialStatus === 'error') credentialLabel = t('Could not fill stored credentials');
  const credentialActions: DockAction[] = credentialSuggestions.map((credential) => ({
    id: `credential-${credential.id}`,
    label:
      credentialSuggestions.length === 1
        ? credentialLabel
        : `${t('Fill with stored credentials')}: ${credential.label}`,
    icon: KeyRound,
    disabled: credentialBusy,
    onSelect: () => fillStoredCredential(credential.id),
  }));
  const moreActions = [...(toPage ? [pcBrowserAction(true, toPage)] : []), ...credentialActions];
  if (fitPage) {
    moreActions.push({
      id: 'fit-page',
      label: t('Fit page to screen'),
      checked: fitPage.fitted,
      checkbox: true,
      separatorBefore: credentialActions.length > 0,
      onSelect: fitPage.toggle,
    });
  }
  if (phone) {
    // The PC pane has no zoom buttons; on the phone they live in ⋯ (the
    // typing bar is always docked under the page) and the external open is
    // the header's own button.
    moreActions.push(
      {
        id: 'zoom-in',
        label: t('Zoom in'),
        icon: ZoomIn,
        separatorBefore: moreActions.length > 0,
        disabled: zoom.level >= zoom.range.max,
        onSelect: () => zoom.set(stepZoom(zoom.level, 1, zoom.range)),
      },
      {
        id: 'zoom-out',
        label: t('Zoom out'),
        icon: ZoomOut,
        disabled: zoom.level <= zoom.range.min,
        onSelect: () => zoom.set(stepZoom(zoom.level, -1, zoom.range)),
      },
      {
        id: 'zoom-reset',
        label: t('Reset zoom'),
        detail: `${Math.round(zoom.level * 100)}%`,
        disabled: zoom.initial,
        onSelect: () => zoom.reset(),
      }
    );
    return moreActions;
  }
  if (api?.browserProfileImportSources) {
    moreActions.push({
      id: 'import-profile',
      label: t('Import from browser'),
      icon: Link2,
      separatorBefore: credentialSuggestions.length > 0,
      onSelect: openImport,
    });
  }
  if (narrow) {
    moreActions.push({
      id: 'open-external',
      label: t('Open in system browser'),
      icon: ExternalLink,
      separatorBefore: moreActions.length > 0,
      disabled: !externalUrl,
      onSelect: () => {
        if (externalUrl) void api?.openExternal(externalUrl);
      },
    });
  }
  moreActions.push(zoomBarAction(moreActions.length > 0));
  return moreActions;
}

/** The "fit page to this device" choice, offered only where the host locks
 *  the page geometry. */
function useRemotePageFit(
  webrtc: ReturnType<typeof useRemoteWebrtc>,
  contentRef: RefObject<HTMLDivElement | null>,
  fitView: ReturnType<typeof useRemoteBrowserStream>['fitView']
) {
  // The menu's choice holds only while the stream's fit is the one it was made over.
  const [explicitFit, setExplicitFit] = useState<{ fitted: boolean; basis: typeof fitView } | null>(null);
  const pageFitted = explicitFit?.basis === fitView ? explicitFit.fitted : fitView.asked;
  const fitPage = webrtc.geometryLocked
    ? {
        fitted: pageFitted,
        toggle: () => {
          const box = contentRef.current?.getBoundingClientRect();
          const viewport = pageFitted ? null : remoteBrowserDriveViewport(box, window.devicePixelRatio || 1);
          if (!pageFitted && !viewport) return;
          webrtc.requestResize(
            viewport
              ? {
                  mode: 'fit-client',
                  cssWidth: viewport.width,
                  cssHeight: viewport.height,
                  deviceScaleFactor: viewport.deviceScaleFactor,
                }
              : { mode: 'page' }
          );
          setExplicitFit({ fitted: !pageFitted, basis: fitView });
        },
      }
    : null;
  return fitPage;
}
export { STREAM_RENEW_MS } from './use-remote-browser-stream';
export const TOUCH_INDICATOR_MS = 450;

/** `onDockClose` is given when the panel shows another session's page: it
 *  replaces the default close (the focused dock) with the viewer's own dock,
 *  and a tab ✕ then only dismisses the view, leaving the page's tab. */
/** The host's extras (tabs, history, saved logins, import) appear only once the connected host advertises them; a
 *  reconnect may reach another host, so each ready connection renders the pane again. */
function useRerenderOnRemoteConnectionReady(): void {
  const [, setConnectionEpoch] = useState(0);
  useEffect(() => {
    const ready = () => setConnectionEpoch((epoch) => epoch + 1);
    window.addEventListener(REMOTE_CONNECTION_READY_EVENT, ready);
    return () => window.removeEventListener(REMOTE_CONNECTION_READY_EVENT, ready);
  }, []);
}

export default function RemoteBrowserPane({
  sessionId,
  viewerSessionId = sessionId,
  active,
  onDockClose,
}: BrowserPaneProps & { viewerSessionId?: string; onDockClose?: () => void }) {
  const api = window.mixdogDesktop;
  const closeDock = onDockClose ?? (() => requestPaneDockClose('browser'));
  // The page this client streams: its own tab until another is selected.
  const [streamId, setStreamId] = useState(sessionId);
  const ownerSessionId = streamId;
  // The phone sheet takes the PC browser dock's structure (header row with the
  // tab strip, ⋯ and close); every other surface keeps the pane as it was.
  const phone = useMobileRemoteSurface();
  const webPage = useRemoteWebPage({ phone, active, sessionId, ownerSessionId });
  const { view: pageView, controller: pageController, picture, streaming } = webPage;
  useEffect(() => {
    if (!picture) followHistoryBack();
  }, [picture]);
  const addressFocused = useRef(false);
  const addressRef = useRef<HTMLInputElement | null>(null);
  const contentRef = useRef<HTMLDivElement | null>(null);
  const imageRef = useRef<HTMLImageElement | null>(null);
  const keyboardRef = useRef<PageTypingField | null>(null);
  const secretFieldRef = useRef<string | null | undefined>(undefined);
  /** Geometry of the newest displayed frame; the input adapter reads it. */
  const frameRef = useRef<RemoteInputFrame | null>(null);
  const imageSize = useRef<{ width: number; height: number } | null>(null);
  const [address, setAddress] = useState('');
  const [frame, setFrame] = useState<StreamFrameMeta | null>(null);
  const [imageUrl, setImageUrl] = useState('');
  const [failure, setFailure] = useState('');
  const [actionFailure, setActionFailure] = useState('');
  const [keyboardOpen, setKeyboardOpen] = useState(false);
  const [touchDot, setTouchDot] = useState<TouchDot | null>(null);
  const [addressHasFocus, setAddressHasFocus] = useState(false);
  const [importOpen, setImportOpen] = useState(false);
  const narrow = useNarrowToolbar();
  // The picture input maps through and zoom transforms: the WebRTC video
  // while it is shown, else the frame image; and the geometry that goes with it.
  const webrtcRef = useRef<ReturnType<typeof useRemoteWebrtc> | null>(null);
  const surfaceRef = useMemo(
    () =>
      ({
        get current(): HTMLElement | null {
          return webrtcRef.current?.showsVideo ? webrtcRef.current.videoRef.current : imageRef.current;
        },
      }) as RefObject<HTMLElement | null>,
    []
  );
  const inputFrameRef = useMemo(
    () =>
      ({
        get current(): RemoteInputFrame | null {
          return webrtcRef.current ? webrtcRef.current.inputFrame(frameRef.current) : frameRef.current;
        },
      }) as RefObject<RemoteInputFrame | null>,
    []
  );
  const routeRef = useRef<((control: DesktopRemoteBrowserControl) => Promise<void>) | null>(null);
  // The view's picture is the page's CSS size, the same for the JPEG and the
  // video (a refused, mid-resize video geometry keeps the frame's).
  const shownGeometry = inputFrameRef.current;
  const pictureGeometry = shownGeometry && shownGeometry.viewportWidth > 0 ? shownGeometry : frame;
  // The phone's view (remote-viewport.ts); the desktop pane keeps its fitted zoom.
  const remoteView = useRemoteView(
    contentRef,
    phone,
    pictureGeometry?.viewportWidth ?? 0,
    pictureGeometry?.viewportHeight ?? 0
  );
  const frameZoom = useRemoteFrameZoom(sessionId, ownerSessionId, surfaceRef);
  const zoom = phone ? remoteView.zoom : frameZoom.zoom;
  const pictureStyle = phone ? remoteView.pictureStyle : frameZoom.pictureStyle;
  const zoomRef = useRef<RemoteZoom | null>(null);
  zoomRef.current = zoom;

  // Another page: nothing of the previous one (frame, image, view) carries over.
  const shownStream = useRef(streamId);
  const forgetView = remoteView.forget;
  const forgetFrameZoom = useRef(frameZoom.forget);
  forgetFrameZoom.current = frameZoom.forget;
  useEffect(() => {
    if (shownStream.current === streamId) return;
    shownStream.current = streamId;
    frameRef.current = null;
    imageSize.current = null;
    setFrame(null);
    setImageUrl('');
    setFailure('');
    setActionFailure('');
    setAddress('');
    forgetView();
    forgetFrameZoom.current(streamId);
  }, [streamId, forgetView]);
  // The pane's own tab is the page it starts from again if it is retargeted.
  useEffect(() => {
    setStreamId(sessionId);
  }, [sessionId]);

  const tapRef = useRef(() => {});
  tapRef.current = () => {
    // The phone raises its keyboard from its typing bar only: a focus once the
    // page has answered comes outside the tap, where iOS opens no keyboard.
    if (phone) return;
    const field = keyboardRef.current;
    if (!field || !browserTakeoverCovers(ownerSessionId, frameRef.current?.documentId ?? '')) return;
    // Already focused after the keyboard was dismissed: focus again to re-raise it.
    if (document.activeElement === field) field.blur();
    field.focus({ preventScroll: true });
  };
  const gestureRef = useRef<TouchView>({
    pinch: () => {},
    pan: () => {},
    panning: () => false,
    fitted: () => true,
    fit: () => {},
    toggle: () => {},
    press: () => {},
  });
  const { inputQueue, settle, input, touch, touchLost, resetDocumentInput, finishComposition } = useRemotePageInput({
    phone,
    tapRef,
    gestureRef,
    routeRef,
    api,
    active: streaming,
    ownerSessionId,
    setActionFailure,
    frameRef: inputFrameRef,
    imageRef: surfaceRef,
    keyboardRef,
    secretFieldRef,
    contentRef,
    addressRef,
    zoomRef,
    setTouchDot,
  });
  const webrtc = useRemoteWebrtc({
    api,
    active: streaming,
    sessionId: ownerSessionId,
    queue: inputQueue,
    frameRef,
    dropInput: resetDocumentInput,
    failure: (message) => setActionFailure(browserInputNotice(message)),
    statsIntervalMs: STREAM_RENEW_MS,
  });
  webrtcRef.current = webrtc;
  routeRef.current = webrtc.route;
  gestureRef.current = phone
    ? {
        pinch: remoteView.pinch,
        pan: remoteView.pan,
        panning: remoteView.zoomed,
        fitted: () => true,
        fit: () => {},
        toggle: remoteView.toggle,
        press: finishComposition,
      }
    : {
        pinch: (scale, x, y, dx, dy) => {
          const box = contentRef.current?.getBoundingClientRect() ?? { width: 0, height: 0 };
          const source = webrtc.showsVideo
            ? webrtc.videoSource()
            : frameRef.current && { width: frameRef.current.width, height: frameRef.current.height };
          frameZoom.pinch(scale, x, y, dx, dy, remotePinchMaxZoom(box, source, window.devicePixelRatio || 1));
        },
        pan: frameZoom.panBy,
        panning: () => frameZoom.zoomRef.current > 1,
        fitted: () => frameZoom.zoomRef.current === 1,
        fit: () => frameZoom.zoom.set(1),
        toggle: () => {},
        press: finishComposition,
      };
  // Geometry is the host's; a phone takes the page at its own size on open
  // (fitOnOpen), any other device only when told to.
  const { awaitingFit, videoShown, fitView } = useRemoteBrowserStream({
    onFrame: webrtc.relayFrame,
    onPresented: webrtc.relayPresented,
    api,
    active: streaming,
    ownerSessionId,
    fitOnOpen: phone,
    contentRef,
    frameRef,
    imageSize,
    addressFocused,
    resetDocumentInput,
    setFrame,
    setImageUrl,
    setFailure,
    setActionFailure,
    setAddress,
  });
  const fitPage = useRemotePageFit(webrtc, contentRef, fitView);
  // A promoted video carries the picture (no JPEG image comes): its frame of
  // the fitted page uncovers a take-over too. Checked as the viewer changes.
  useEffect(() => {
    const shown = awaitingFit && webrtc.showsVideo ? webrtc.inputFrame(frameRef.current) : null;
    if (shown) videoShown(shown);
  });

  useEffect(() => {
    if (keyboardOpen) keyboardRef.current?.focus();
  }, [keyboardOpen]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: api is window.mixdogDesktop; keeping it as a dependency refreshes the callback if the bridge object is replaced.
  const control = useCallback(
    async (next: DesktopRemoteBrowserControl) => {
      if (!api?.remoteBrowserControl) return;
      setActionFailure('');
      await inputQueue.enqueue(next);
    },
    [api, inputQueue]
  );

  // The sheet holding this page asks before Back or its swipe closes it: while
  // the shown page can go back, it goes back instead.
  const paneRef = useRef<HTMLDivElement | null>(null);
  const pageBack = useRef((): boolean => false);
  pageBack.current = () => {
    if (!phone || !active) return false;
    if (!picture) {
      if (!pageView.canGoBack || !backWithinLayer()) return false;
      pageController.go('back');
      return true;
    }
    if (failure || !frame?.canGoBack || frame.dialog) return false;
    void control({ type: 'back' });
    return true;
  };
  useEffect(() => {
    const onSheetBack = (event: Event) => {
      const pane = paneRef.current;
      const sheet = event.target as Element | null;
      if (pane && sheet && sheetHoldsBrowserSurface(sheet, pane) && pageBack.current()) event.preventDefault();
    };
    document.addEventListener(SHEET_BACK_EVENT, onSheetBack, true);
    return () => document.removeEventListener(SHEET_BACK_EVENT, onSheetBack, true);
  }, []);

  const navigate = useCallback(
    (raw: string) => {
      const url = normalizeAddressInput(raw);
      if (!url) return;
      setAddress(url);
      void control({ type: 'navigate', url });
    },
    [control]
  );

  useRerenderOnRemoteConnectionReady();
  const {
    newTab,
    setNewTab,
    tabs,
    tabsSupported,
    selectTab,
    openTab,
    stripTabs,
    closeDockTab,
    addressNewTab,
    createStripTab,
    openBeside,
  } = useRemoteDockTabs({
    api,
    active,
    sessionId,
    streamId,
    setStreamId,
    setActionFailure,
    frameTabs: frame?.tabs,
    setAddress,
    addressRef,
    closeDock,
    borrowed: Boolean(onDockClose),
  });
  const page = useRemoteWebPageTabs({
    page: webPage,
    phone,
    active,
    sessionId,
    ownerSessionId,
    pcTabs: stripTabs,
    streamId,
    pictureFrame: frame,
    selectPcTab: selectTab,
    openOnPc: (url, inNewTab) => {
      if (!(inNewTab && openBeside(url, navigate))) navigate(url);
    },
  });
  /** An address the person gave: a page of the PC the phone can draw, else the PC's browser. */
  const openAddress = (raw: string, inNewTab: boolean, open = page.open) => {
    const url = normalizeAddressInput(raw);
    if (!url) return;
    if (pageView.notice) pageController.dismiss('notice');
    if (open(url, inNewTab && tabsSupported)) setNewTab(false);
    else if (inNewTab && tabsSupported) {
      page.setAside();
      void openTab(url);
    } else if (picture) {
      page.seenOnPc();
      navigate(url);
    } else pageController.leave({ handoff: url });
  };
  const go = (raw: string) => {
    setHistorySuggestions([]);
    openAddress(raw, newTab);
  };
  useEffect(() => {
    if (!picture && !addressHasFocus) setAddress(pageView.url);
  }, [picture, addressHasFocus, pageView.url]);

  // A chat link or page card asks this session's pane for an address; the
  // host page loads it (the tap usually reveals the pane in the same press).
  const takeAddress = useRef((_request: { url: string; newTab: boolean }) => {});
  takeAddress.current = ({ url, newTab: inNewTab }) => {
    openAddress(url, inNewTab, page.openLink);
  };
  // A page the phone draws itself starts at the tap, before the panel is open: what it last showed is not seen first.
  const takesNow = useRef(webPage.opens);
  takesNow.current = webPage.opens;
  useLayoutEffect(
    () =>
      onBrowserPageAddressTaken(
        sessionId,
        (request) => takeAddress.current(request),
        ({ url, agent }) => (active || !agent) && takesNow.current(url)
      ),
    [active, sessionId]
  );
  useEffect(() => {
    if (!active) return undefined;
    return onBrowserPageAddressTaken(sessionId, (request) => takeAddress.current(request));
  }, [active, sessionId]);
  // "Import" on a refused sign-in's card names the conversation that shows it, whichever session's page is here.
  useEffect(
    () =>
      onBrowserImportRequested(viewerSessionId, () => {
        if (window.mixdogDesktop?.browserProfileImportSources) setImportOpen(true);
      }),
    [viewerSessionId]
  );

  const { historySuggestions, setHistorySuggestions } = useHistorySuggestions(api, address, addressHasFocus);
  // A loopback page is the PC's own and already shown here; this device's
  // browser would reach itself, so it has no "system browser" to go to.
  const externalUrl =
    picture && frame?.url && frame.url !== 'about:blank' && !isLoopbackWebUrl(frame.url) ? frame.url : '';
  // The phone docks the typing bar under the page, always shown, in the
  // chat composer's look with a send button; the soft keyboard lowers with the
  // system back / keyboard dismiss. Elsewhere the toolbar button toggles it.
  const documentId = frame?.documentId ?? '';
  const keyboardBar = (
    <RemoteKeyboardBar
      keyboardRef={keyboardRef}
      secretFieldRef={secretFieldRef}
      documentId={documentId}
      field={frame?.focusedField}
      active={streaming}
      open={phone || keyboardOpen}
      phone={phone}
      onClose={() => setKeyboardOpen(false)}
      onSend={input.submit}
      onLost={() => setActionFailure(BROWSER_TYPING_LOST)}
      input={input}
    />
  );
  // After the line has taken over the field (its layout effect).
  const fieldPending = frame?.focusedField?.pending === true;
  // biome-ignore lint/correctness/useExhaustiveDependencies: the page having told its field is a trigger; the client reads the field itself.
  useEffect(() => settle(streaming ? documentId : ''), [settle, streaming, documentId, fieldPending]);
  const signIn = useSyncExternalStore(onBrowserTakeoverChange, () =>
    browserTakeoverRequest(ownerSessionId, documentId, frame?.tabs)
  );
  // A PC that says nothing of its sign-in pages keeps the view it always had, and there is nothing to be done with on a
  // page whose provider refused the sign-in: its card offers what else there is.
  const takeover = useLoginTakeover(ownerSessionId, signIn?.id ?? '', signIn !== null);
  const signInOpen = takeover !== null && !takeover.refusedProvider;
  const pictureActions = useRemoteMoreActions({
    api,
    ownerSessionId,
    active: streaming,
    frame,
    phone,
    narrow,
    zoom,
    externalUrl,
    openImport: () => setImportOpen(true),
    fitPage,
    toPage: page.switchable ? page.toPage : null,
  });
  const moreActions = picture ? pictureActions : [pcBrowserAction(false, page.toPicture)];
  const pageControl = async ({ type }: DesktopRemoteBrowserControl) => {
    if (pageView.view === 'off') pageController.retry();
    else if (type === 'back' || type === 'forward' || type === 'reload' || type === 'stop') pageController.go(type);
  };
  const closeStripTab = async (id: string) => {
    if (!page.closeTab(id)) await closeDockTab(id);
    else if (!stripTabs.length) closeDock();
  };
  const createTab =
    createStripTab &&
    (async () => {
      if (!tabsSupported) page.setAside();
      await createStripTab();
    });

  return (
    <div ref={paneRef} className="browser-pane browser-remote-pane" data-surface-active={active ? 'true' : 'false'}>
      {phone && (
        <RemotePhoneHeader
          streamId={streamId}
          frame={frame}
          externalUrl={externalUrl}
          stripTabs={page.stripTabs}
          moreActions={moreActions}
          selectTab={page.selectTab}
          closeDockTab={closeStripTab}
          createStripTab={createTab}
          closeDock={closeDock}
        />
      )}
      <div className="browser-pane-toolbar">
        <RemoteNavButtons
          frame={picture ? frame : pageView}
          iconSize={phone ? 15 : 16}
          control={picture ? control : pageControl}
        />
        <RemoteAddressForm
          addressRef={addressRef}
          addressFocused={addressFocused}
          address={address}
          setAddress={setAddress}
          setAddressHasFocus={setAddressHasFocus}
          newTab={newTab}
          setNewTab={setNewTab}
          externalUrl={externalUrl}
          historySuggestions={historySuggestions}
          go={go}
        />
        {phone && api?.browserProfileImportSources && (
          <button
            type="button"
            className="browser-pane-nav-button browser-pane-import-button"
            onClick={() => setImportOpen(true)}
            aria-label={t('Import from browser')}
            data-tooltip={t('Import from browser')}
          >
            <Link2 size={16} />
          </button>
        )}
        {!phone && (
          <RemoteToolbarActions
            api={api}
            keyboardOpen={keyboardOpen}
            setKeyboardOpen={setKeyboardOpen}
            narrow={narrow}
            externalUrl={externalUrl}
            moreActions={moreActions}
          />
        )}{' '}
      </div>
      {!phone && tabsSupported && tabs.length > 0 && (
        <div className="browser-pane-popup-tabs">
          <BrowserTabStrip
            tabs={stripTabs}
            onSelect={async (id) => selectTab(id)}
            onClose={closeDockTab}
            onCreate={addressNewTab}
          />
        </div>
      )}
      <BrowserImportDialog open={importOpen} onClose={() => setImportOpen(false)} /> {!phone && keyboardBar}
      <div className="browser-remote-stage">
        <RemoteBrowserContent
          contentRef={contentRef}
          imageRef={imageRef}
          input={input}
          touch={touch}
          touchLost={touchLost}
          imageUrl={imageUrl}
          title={frame?.title}
          pictureStyle={pictureStyle}
          zoom={zoom}
          failure={failure}
          actionFailure={actionFailure}
          setActionFailure={setActionFailure}
          touchDot={touchDot}
          zoomPill={!phone}
          videoRef={webrtc.videoRef}
          showsVideo={webrtc.showsVideo && !awaitingFit}
          covered={awaitingFit}
          behind={!picture}
          finishComposition={finishComposition}
        />
        {!picture && <RemoteWebPage view={pageView} controller={pageController} onPicture={page.toPicture} />}
        {picture && pageView.notice && !actionFailure && (
          <WebPageNotice refused={pageView.refused} onDismiss={() => pageController.dismiss('notice')} />
        )}
        {/* Every touch on the page drives the PC page, so the phone's
            swipe that pushes this sheet away starts on its own edge strip. */}
        {phone && <div className="browser-remote-swipe-grip" data-edge-swipe-grip="" aria-hidden="true" />}
        {frame?.list && streaming && !awaitingFit && (
          <BrowserPageList
            key={`${frame.documentId}:${frame.list.id}`}
            list={frame.list}
            picture={surfaceRef}
            page={contentRef}
            phone={phone}
            keyboard={phone ? undefined : keyboardRef}
            choose={(requestId, index) =>
              void control({ type: 'choose-option', requestId, index, documentId: frame.documentId })
            }
          />
        )}
        {picture && frame?.dialog && (
          <BrowserPagePrompts
            key={`${frame.documentId}:${frame.dialog.id}`}
            frame={frame}
            active={active && !importOpen}
            control={async (action) => {
              if (action.type === 'answer-dialog') await control({ ...action, documentId: frame.documentId });
            }}
          />
        )}
      </div>
      {picture && signIn && signInOpen && <RemoteTakeoverRow key={signIn.id} request={signIn} />}
      {phone && picture && keyboardBar}
    </div>
  );
}

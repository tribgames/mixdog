import {
  type ComponentProps,
  type RefObject,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { FRAME_TAKES_NO_FOCUS } from '../shared/frame-focus';
import type { ViewerPlace } from '../shared/viewer-place';
import type { VisualizePaneView } from '../shared/visualize';
import { postToPage, visualizeFeedbackPageMessage } from '../shared/visualize-feedback';
import { pictureOriginal, useFullPicture } from './fitted-picture';
import { pageMediaPause, pageMediaSeek, useMediaResume, useUnseenMediaRest } from './media-resume';
import { useSeen, useViewKept } from './unseen';
import { askViewerPlace, returnViewer } from './viewer-place';
import { isBlankFrame, onceSized, watchBox } from './visualize-frame-size';
import { enforceVisualizeFrameCap, noteVisualizeFrame, noteVisualizePageMessage } from './visualize-live-frames';
import {
  rememberVisualizePage,
  takeVisualizePageLanding,
  visualizePageFields,
  visualizePagePlaces,
  visualizePageRecord,
} from './visualize-page-memory';

/** How long a reloaded page may take to run its page script before it is
 *  shown without its scroll position, or what was typed in it, restored. */
const SCROLL_RESTORE_WAIT_MS = 1_500;
/** Lets the restored scroll and texts reach the page and paint before the swap. */
const SCROLL_RESTORE_SETTLE_MS = 60;
/** How long a document viewer may take to stand at its place again before it is shown without: it told that place itself, so it
 *  can be asked to go there once its file is read, however long. */
const VIEWER_RETURN_WAIT_MS = 8_000;

export interface FrameBufferSpec {
  /** Same value = same document (the file), so its scroll position carries over. */
  doc: string;
  /** The file's revision: the same one is the same page, under another address when its session was parked. */
  revision?: number;
}

/** A pane frame's double buffer: new content (a `spec` that is not `same` as
 *  the shown one) loads in a hidden frame over the shown one, which it
 *  replaces once `backLoaded` is called and its page has taken the restored
 *  scroll. `spec` changes identity only when its content does; one that
 *  `retires` the shown page replaces it at once, unbuffered.
 *  `memory` names the pane whose pages are remembered (`visualizePageKey` without the document): a page let go while
 *  nobody saw it is put back where it was, with what the user had filled in; `onPlaced` says when it is. */
export function useFrameBuffer<S extends FrameBufferSpec>(
  spec: S,
  same: (left: S, right: S) => boolean,
  page: boolean,
  retires?: (shown: S, next: S) => boolean,
  swapOnPageReady = false,
  memory?: { pane: string; onPlaced?(): void }
) {
  type Spec = S & { id: number };
  const ids = useRef(0);
  const [front, setFront] = useState<Spec>({ ...spec, id: 0 });
  const [back, setBack] = useState<Spec | null>(null);
  const [loadedId, setLoadedId] = useState(-1);
  const frontFrame = useRef<HTMLIFrameElement>(null);
  const backFrame = useRef<HTMLIFrameElement>(null);
  const pageKey = (shown: Spec) => (page && memory ? `${memory.pane}\0${shown.doc}` : '');
  const [returning] = useState(() => visualizePageRecord(pageKey(front)));
  const scroll = useRef<{ x: number; y: number } | null>(returning ?? null);
  const pageReady = useRef(false);
  const swapping = useRef(false);
  const onReady = useRef<(() => void) | null>(null);
  /** The element with the focus in the shown page, as its page script tells. */
  const focused = useRef('');
  /** The same of a page that had the user's focus as another took its place; null: it had none. */
  const handedOn = useRef<string | null>(null);
  /** What the pending page announced (`ready`, `tweaks`) before it was shown. */
  const announced = useRef<unknown[]>([]);
  const timers = useRef<number[]>([]);
  const clearTimers = () => {
    for (const timer of timers.current) clearTimeout(timer);
    timers.current = [];
    onReady.current = null;
  };

  // New content goes to the back frame; a newer one replaces a pending one.
  // biome-ignore lint/correctness/useExhaustiveDependencies: the shown spec is read at the moment the content changes
  useEffect(() => {
    if (same(spec, front)) {
      setBack(null);
      return;
    }
    ids.current += 1;
    const id = ids.current;
    // Out of sight, the shown frame may still wait for its page: that one never starts.
    const waiting = frontFrame.current && isBlankFrame(frontFrame.current) && spec.doc === front.doc;
    if (waiting || retires?.(front, spec)) {
      clearTimers();
      setFront({ ...spec, id });
      setBack(null);
      return;
    }
    setBack((pending) => (pending && same(pending, spec) ? pending : { ...spec, id }));
  }, [spec]);

  const frontIdRef = useRef(front.id);
  frontIdRef.current = front.id;
  const backLoadedRef = useRef<() => void>(() => {});
  const frontKeyRef = useRef('');
  frontKeyRef.current = pageKey(front);
  const frontRevisionRef = useRef(front.revision);
  frontRevisionRef.current = front.revision;
  const [placed, setPlaced] = useState(!returning);
  const putBack = useRef(returning);
  const placeTimer = useRef<number | undefined>(undefined);
  const settlePlace = (after: number) => {
    clearTimeout(placeTimer.current);
    placeTimer.current = window.setTimeout(() => setPlaced(true), after);
  };
  /** Gives `frame` what the user had filled in, when it shows the very revision he did it on. */
  const fillAgain = (shown: Spec, frame: HTMLIFrameElement) => {
    const fields = visualizePageFields(pageKey(shown), shown.revision);
    if (fields.length) postToPage(frame, { type: 'fill', fields: [...fields] });
  };
  const placeFront = useRef(() => {});
  placeFront.current = () => {
    const record = putBack.current;
    const frame = frontFrame.current;
    if (!record || !frame) return;
    putBack.current = undefined;
    fillAgain(front, frame);
    postToPage(frame, { type: 'scroll-to', x: record.x, y: record.y });
    settlePlace(SCROLL_RESTORE_SETTLE_MS);
  };
  useEffect(() => () => clearTimeout(placeTimer.current), []);
  const frontPainted = page && placed && loadedId === front.id;
  const onPlacedRef = useRef(memory?.onPlaced);
  onPlacedRef.current = memory?.onPlaced;
  // biome-ignore lint/correctness/useExhaustiveDependencies: another shown page paints of its own
  useEffect(() => {
    if (!frontPainted) return undefined;
    noteVisualizeFrame(frontFrame.current, { changed: true });
    if (frontKeyRef.current) rememberVisualizePage(frontKeyRef.current, {});
    let handle = requestAnimationFrame(() => {
      handle = requestAnimationFrame(() => onPlacedRef.current?.());
    });
    return () => cancelAnimationFrame(handle);
  }, [frontPainted, front.id]);

  // A frame without a box (its panel closed) has its document scrolled to the top: that is not where the user left it, and it
  // goes back there once it has a box again.
  const boxless = useRef(false);
  // biome-ignore lint/correctness/useExhaustiveDependencies: another shown page has a frame of its own
  useEffect(() => {
    const frame = frontFrame.current;
    if (!page || !frame) return undefined;
    return watchBox(frame, (boxed) => {
      const left = boxed && boxless.current && !putBack.current ? scroll.current : null;
      boxless.current = !boxed;
      if (left) postToPage(frame, { type: 'scroll-to', x: left.x, y: left.y });
    });
  }, [page, front.id]);

  // The shown page's scroll, as its page script reports it; the pending
  // page's `ready` says its script is there to take the restored scroll (and
  // lets an endless-subresource page report ready without waiting for `load`).
  useEffect(() => {
    if (!page) return undefined;
    const onMessage = (event: MessageEvent) => {
      if (!event.source) return;
      const message = visualizeFeedbackPageMessage(event.data);
      if (!message) return;
      const fromFront = event.source === frontFrame.current?.contentWindow;
      if (fromFront && message.type === 'scrolled' && boxless.current) return;
      if (fromFront) {
        noteVisualizePageMessage(frontFrame.current, message);
        if (message.type === 'focused') focused.current = message.selector;
        const key = frontKeyRef.current;
        if (message.type === 'ready') placeFront.current();
        else if (key && putBack.current && message.type === 'sounds' && frontFrame.current) {
          const places = visualizePagePlaces(key, frontRevisionRef.current);
          if (places.length) postToPage(frontFrame.current, { type: 'media-to', places: [...places] });
        }
        // Until it is put back, what the page says is not yet the user's.
        else if (key && !putBack.current && message.type === 'media')
          rememberVisualizePage(key, { media: { places: message.places, revision: frontRevisionRef.current } });
        else if (key && !putBack.current && message.type === 'used')
          rememberVisualizePage(key, { fields: message.fields, revision: frontRevisionRef.current });
        else if (key && !putBack.current && message.type === 'scrolled')
          rememberVisualizePage(key, { x: message.x, y: message.y });
      }
      if (message.type === 'scrolled' && fromFront) {
        scroll.current = { x: message.x, y: message.y };
      } else if (swapOnPageReady && message.type === 'ready' && event.source === frontFrame.current?.contentWindow) {
        setLoadedId(frontIdRef.current);
      } else if (
        (message.type === 'ready' ||
          message.type === 'tweaks' ||
          message.type === 'used' ||
          message.type === 'media') &&
        event.source === backFrame.current?.contentWindow
      ) {
        // Elements, Comment and Tweaks bind to the shown frame, which this one
        // is not yet: they get these again once it is (see the replay below).
        announced.current.push(event.data);
        if (message.type === 'ready') {
          pageReady.current = true;
          if (onReady.current) onReady.current();
          else if (swapOnPageReady) backLoadedRef.current();
        }
      }
    };
    window.addEventListener('message', onMessage);
    return () => window.removeEventListener('message', onMessage);
  }, [page, swapOnPageReady]);

  // A different pending frame starts clean; so does unmounting.
  // biome-ignore lint/correctness/useExhaustiveDependencies: the pending frame's identity is the trigger
  useEffect(() => {
    pageReady.current = false;
    swapping.current = false;
    announced.current = [];
    return clearTimers;
  }, [back?.id]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: the swap (a new shown frame) is the trigger
  useLayoutEffect(() => {
    const queued = announced.current;
    announced.current = [];
    const selector = handedOn.current;
    handedOn.current = null;
    focused.current = '';
    // Taken out, a frame leaves the focus to the document. This one cannot take it by itself (FRAME_TAKES_NO_FOCUS).
    if (selector !== null && frontFrame.current && document.activeElement === document.body) {
      frontFrame.current.focus({ preventScroll: true });
      if (selector) postToPage(frontFrame.current, { type: 'focus', selector });
    }
    const source = frontFrame.current?.contentWindow;
    if (!source) return;
    for (const data of queued) window.dispatchEvent(new window.MessageEvent('message', { data, source }));
  }, [front.id]);

  /** `focused`, while the user's focus is in the shown page; else null. */
  const heldFocus = () => (document.activeElement === frontFrame.current ? focused.current : null);
  const swap = (shown: Spec) => {
    clearTimers();
    swapping.current = false;
    handedOn.current = heldFocus();
    if (shown.doc !== front.doc) {
      scroll.current = null;
      if (handedOn.current) handedOn.current = '';
    }
    putBack.current = undefined;
    setPlaced(true);
    setFront(shown);
    setBack(null);
    setLoadedId(shown.id);
  };
  const frontLoaded = (id: number) => {
    setLoadedId(id);
    // The page script attaches after the load; one that never does is shown where it is.
    if (putBack.current) settlePlace(SCROLL_RESTORE_WAIT_MS);
  };
  const backLoaded = () => {
    const pending = back;
    const frame = backFrame.current;
    if (!pending || swapping.current) return;
    swapping.current = true;
    const restore = scroll.current;
    const filled = visualizePageFields(pageKey(pending), pending.revision).length > 0;
    if (!page || !frame || !(restore || filled || heldFocus()) || pending.doc !== front.doc) {
      swap(pending);
      return;
    }
    // The page script attaches after the load: wait for it (bounded), put the
    // document back where it was, give that a moment, then show the page.
    const place = () => {
      onReady.current = null;
      if (!restore && !filled) {
        swap(pending);
        return;
      }
      fillAgain(pending, frame);
      if (restore) postToPage(frame, { type: 'scroll-to', x: restore.x, y: restore.y });
      timers.current.push(window.setTimeout(() => swap(pending), SCROLL_RESTORE_SETTLE_MS));
    };
    if (pageReady.current) place();
    else {
      onReady.current = place;
      timers.current.push(window.setTimeout(() => swap(pending), SCROLL_RESTORE_WAIT_MS));
    }
  };
  backLoadedRef.current = backLoaded;
  return { front, back, loadedId, frontFrame, backFrame, frontLoaded, backLoaded };
}

/** A network-off page runs no worker of any kind (dedicated, shared, `blob:`): a worker's request names no window, frame or referrer,
 *  so no filter could tie it to the page. The page server answers `Allow-CSP-From` so the frame may carry this. */
const NETWORK_OFF_FRAME_POLICY = "worker-src 'none'";
const embeddedPolicy = (page: boolean, spec: { networkAllowed: boolean }) =>
  page && !spec.networkAllowed ? ({ csp: NETWORK_OFF_FRAME_POLICY } as Record<string, string>) : {};

const sameFrameSource = (left: { src: string; revision: number }, right: { src: string; revision: number }): boolean =>
  left.src === right.src && left.revision === right.revision;

/** One page's frame, for its whole life: shown at once, or behind the shown one (`pending`) until it takes its place. */
function PageFrame({
  frameRef,
  src,
  pending,
  onLoad,
  place,
  className,
  ...frame
}: ComponentProps<'iframe'> & {
  frameRef: RefObject<HTMLIFrameElement | null>;
  src: string;
  pending: boolean;
  onLoad(): void;
  /** Where the document viewer it holds is to stand, if anywhere: it is loaded once it stands there. */
  place?(): ViewerPlace | undefined;
}) {
  const latest = useRef({ onLoad, place });
  latest.current = { onLoad, place };
  const wait = useRef<ReturnType<typeof setTimeout>>(undefined);
  useLayoutEffect(() => {
    const element = frameRef.current;
    if (!element || !latest.current.place) return undefined;
    const end = returnViewer(
      element,
      () => latest.current.place?.(),
      () => {
        clearTimeout(wait.current);
        latest.current.onLoad();
      }
    );
    return () => {
      end();
      clearTimeout(wait.current);
    };
  }, [frameRef]);
  useLayoutEffect(() => {
    const element = frameRef.current;
    // A parked session's pane has no address yet: its frame stays blank for the one that comes.
    if (!element || !src || !isBlankFrame(element)) return undefined;
    return onceSized(element, () => {
      element.src = src;
      enforceVisualizeFrameCap();
    });
  }, [frameRef, src]);
  return (
    <iframe
      ref={frameRef}
      {...frame}
      className={pending ? `${className ?? ''} visualize-frame-pending`.trim() : className}
      aria-hidden={pending || undefined}
      tabIndex={pending ? -1 : undefined}
      onLoad={(event) => {
        if (isBlankFrame(event.currentTarget)) return;
        if (place?.()) wait.current = setTimeout(() => latest.current.onLoad(), VIEWER_RETURN_WAIT_MS);
        else onLoad();
      }}
    />
  );
}

function BufferedFrame({
  src,
  revision,
  doc,
  page,
  title,
  className,
  sandbox,
  referrerPolicy,
  networkAllowed = false,
  onReady,
  memory,
}: {
  src: string;
  revision: number;
  doc: string;
  /** A live page running the feedback page script (scroll can be restored). */
  page: boolean;
  networkAllowed?: boolean;
  title: string;
  className?: string;
  sandbox?: string;
  referrerPolicy?: 'no-referrer';
  onReady?(revision: number): void;
  /** See `useFrameBuffer`; a document viewer is put back where it stood too. */
  memory?: { pane: string; onPlaced?(): void };
}) {
  const spec = useMemo(() => ({ src, revision, doc, networkAllowed }), [src, revision, doc, networkAllowed]);
  const { front, back, loadedId, frontFrame, backFrame, frontLoaded, backLoaded } = useFrameBuffer(
    spec,
    sameFrameSource,
    page,
    revokesNetwork,
    true,
    memory
  );
  const viewerPane = page ? undefined : memory?.pane;
  const placeOf = (shown: { doc: string }) =>
    viewerPane === undefined ? undefined : () => visualizePageRecord(`${viewerPane}\0${shown.doc}`)?.viewer;
  // The viewer that takes another's place stands where that one did.
  // biome-ignore lint/correctness/useExhaustiveDependencies: another frame on its way is the trigger
  useEffect(() => {
    if (!back || viewerPane === undefined) return;
    const key = `${viewerPane}\0${front.doc}`;
    void askViewerPlace(frontFrame.current).then((viewer) => {
      if (viewer) rememberVisualizePage(key, { viewer });
    });
  }, [back?.id]);
  const reported = useRef<number | null>(null);
  const onReadyRef = useRef(onReady);
  onReadyRef.current = onReady;
  useEffect(() => {
    if (back !== null || loadedId !== front.id || reported.current === front.id) return;
    reported.current = front.id;
    onReadyRef.current?.(front.revision);
  }, [back, loadedId, front.id, front.revision]);
  // `allow` lets a page's own video fullscreen button work; the sandbox still
  // isolates everything else.
  const frameProps = {
    title,
    className,
    sandbox,
    referrerPolicy,
    allow: `fullscreen; ${FRAME_TAKES_NO_FOCUS}`,
    'data-visualize-page': page ? '' : undefined,
  };
  return (
    <div className="visualize-frame-stack">
      <PageFrame
        key={front.id}
        frameRef={frontFrame}
        src={front.src}
        pending={false}
        {...frameProps}
        {...embeddedPolicy(page, front)}
        place={placeOf(front)}
        onLoad={() => frontLoaded(front.id)}
      />
      {back ? (
        <PageFrame
          key={back.id}
          frameRef={backFrame}
          src={back.src}
          pending
          {...frameProps}
          {...embeddedPolicy(page, back)}
          place={placeOf(back)}
          onLoad={backLoaded}
        />
      ) : null}
    </div>
  );
}

/** A player goes on where it stood in the window it comes from, whatever this one remembers of it from before. */
function landMedia(node: HTMLMediaElement, { time, playing }: { time: number; playing: boolean }): void {
  const land = () => {
    pageMediaSeek(node, time);
    if (playing) void node.play()?.catch(() => undefined);
    else pageMediaPause(node);
  };
  if (node.readyState >= 1) land();
  else node.addEventListener('loadedmetadata', land, { once: true });
}

/** A picture pane: a paired device's copy made for its screen gives way to the original once the zoom draws it larger. */
function PanePicture({ src, label }: { src: string; label: string }) {
  const [image, setImage] = useState<HTMLImageElement | null>(null);
  const [drawn, setDrawn] = useState(0);
  const shown = useFullPicture(src, drawn);
  const fitted = pictureOriginal(src) !== undefined;
  useEffect(() => {
    if (!image || !fitted) return undefined;
    const observer = new ResizeObserver(() => setDrawn(image.getBoundingClientRect().width));
    // `zoom` leaves the picture's own size as it is: its layer grows.
    for (const node of [image, image.parentElement]) if (node) observer.observe(node);
    return () => observer.disconnect();
  }, [image, fitted]);
  return <img ref={setImage} src={shown} alt={label} />;
}

export function PaneContent({
  pane,
  revision = 0,
  networkAllowed = false,
  onReady,
  memory,
  media,
}: {
  pane: VisualizePaneView;
  revision?: number;
  networkAllowed?: boolean;
  onReady?(revision: number): void;
  /** See `useFrameBuffer`. */
  memory?: { pane: string; onPlaced?(): void };
  /** A paired device's audio or video: which pane it is, how its URL is resolved again (a stream whose lease ended), and what
   *  shows a failure nothing renewed. */
  media?: { identity: string; renew(): Promise<unknown>; onError(): void };
}) {
  const doc = `${pane.target}\0${pane.version ?? ''}`;
  const pageKey = memory ? `${memory.pane}\0${doc}` : '';
  // A playing pane goes on where it was when its stream is replaced (a reconnect, a session that was parked) or its lease
  // renewed.
  const resume = useMediaResume(media?.identity ?? (pageKey || `${pane.target}\0${pane.url}`), {
    renew: media?.renew,
    onError: media?.onError,
    keepPosition: true,
  });
  const viewer = pane.kind === 'pdf' || pane.kind === 'document';
  const shown = useRef<HTMLMediaElement | null>(null);
  const playable = useViewKept(true, shown);
  useUnseenMediaRest(shown, useSeen(true, shown), playable);
  const streamed = useRef<HTMLMediaElement | null>(null);
  // A player taken out of the page reads on until it is collected: one of a paired device's stream lets go of it at once.
  useEffect(
    () => () => {
      const node = streamed.current;
      queueMicrotask(() => {
        if (!node || node.isConnected) return;
        node.removeAttribute('src');
        node.load();
      });
    },
    []
  );
  const remote = media !== undefined;
  const player = useCallback(
    (node: HTMLMediaElement | null) => {
      resume(node);
      shown.current = node;
      if (node && remote) streamed.current = node;
      const landed = node && pageKey ? takeVisualizePageLanding(pageKey)?.media : undefined;
      if (node && landed) landMedia(node, landed);
    },
    [resume, pageKey, remote]
  );
  if (pane.kind === 'html') {
    // A project page from the tokenized loopback page server: its own origin,
    // never the app's, and no top-level navigation or popups.
    return (
      <BufferedFrame
        src={pane.url}
        revision={revision}
        doc={doc}
        page
        networkAllowed={networkAllowed}
        title={pane.label}
        sandbox="allow-scripts allow-same-origin allow-forms allow-modals"
        referrerPolicy="no-referrer"
        onReady={onReady}
        memory={memory}
      />
    );
  }
  // PDFs and converted Office documents use Chromium's built-in viewer,
  // which a sandboxed frame would refuse.
  if (viewer) {
    return (
      <BufferedFrame
        src={pane.url}
        revision={revision}
        doc={doc}
        page={false}
        title={pane.label}
        className="visualize-document-frame"
        onReady={onReady}
        memory={memory}
      />
    );
  }
  if (pane.kind === 'image') return <PanePicture src={pane.url} label={pane.label} />;
  if (pane.kind === 'audio') {
    // biome-ignore lint/a11y/useMediaCaption: agent-produced media carries no caption track.
    return <audio ref={player} src={playable ? pane.url : undefined} controls />;
  }
  // biome-ignore lint/a11y/useMediaCaption: agent-produced media carries no caption track.
  return <video ref={player} src={playable ? pane.url : undefined} controls />;
}

/** Revoked outside network: the permissive page must not keep running while its replacement loads. */
export function revokesNetwork(shown: { networkAllowed: boolean }, next: { networkAllowed: boolean }): boolean {
  return shown.networkAllowed && !next.networkAllowed;
}

import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { VisualizePaneView } from '../shared/visualize';
import { postToPage, visualizeFeedbackPageMessage } from '../shared/visualize-feedback';
import { useMediaResume } from './media-resume';

/** How long a reloaded page may take to run its page script before it is
 *  shown without its scroll position restored. */
const SCROLL_RESTORE_WAIT_MS = 1_500;
/** Lets the restored scroll reach the page and paint before the swap. */
const SCROLL_RESTORE_SETTLE_MS = 60;

export interface FrameBufferSpec {
  /** Same value = same document (the file), so its scroll position carries over. */
  doc: string;
}

/** A pane frame's double buffer: new content (a `spec` that is not `same` as
 *  the shown one) loads in a hidden frame over the shown one, which it
 *  replaces once `backLoaded` is called and its page has taken the restored
 *  scroll. `spec` changes identity only when its content does; one that
 *  `retires` the shown page replaces it at once, unbuffered. */
export function useFrameBuffer<S extends FrameBufferSpec>(
  spec: S,
  same: (left: S, right: S) => boolean,
  page: boolean,
  retires?: (shown: S, next: S) => boolean,
  swapOnPageReady = false
) {
  type Spec = S & { id: number };
  const ids = useRef(0);
  const [front, setFront] = useState<Spec>({ ...spec, id: 0 });
  const [back, setBack] = useState<Spec | null>(null);
  const [loadedId, setLoadedId] = useState(-1);
  const frontFrame = useRef<HTMLIFrameElement>(null);
  const backFrame = useRef<HTMLIFrameElement>(null);
  const scroll = useRef<{ x: number; y: number } | null>(null);
  const pageReady = useRef(false);
  const swapping = useRef(false);
  const onReady = useRef<(() => void) | null>(null);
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
    if (retires?.(front, spec)) {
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

  // The shown page's scroll, as its page script reports it; the pending
  // page's `ready` says its script is there to take the restored scroll (and
  // lets an endless-subresource page report ready without waiting for `load`).
  useEffect(() => {
    if (!page) return undefined;
    const onMessage = (event: MessageEvent) => {
      if (!event.source) return;
      const message = visualizeFeedbackPageMessage(event.data);
      if (!message) return;
      if (message.type === 'scrolled' && event.source === frontFrame.current?.contentWindow) {
        scroll.current = { x: message.x, y: message.y };
      } else if (swapOnPageReady && message.type === 'ready' && event.source === frontFrame.current?.contentWindow) {
        setLoadedId(frontIdRef.current);
      } else if (
        (message.type === 'ready' || message.type === 'tweaks') &&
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
    const source = frontFrame.current?.contentWindow;
    if (!source) return;
    for (const data of queued) window.dispatchEvent(new window.MessageEvent('message', { data, source }));
  }, [front.id]);

  const swap = (shown: Spec) => {
    clearTimers();
    swapping.current = false;
    if (shown.doc !== front.doc) scroll.current = null;
    setFront(shown);
    setBack(null);
    setLoadedId(shown.id);
  };
  const frontLoaded = (id: number) => setLoadedId(id);
  const backLoaded = () => {
    const pending = back;
    const frame = backFrame.current;
    if (!pending || swapping.current) return;
    swapping.current = true;
    const restore = scroll.current;
    if (!page || !frame || !restore || pending.doc !== front.doc) {
      swap(pending);
      return;
    }
    // The page script attaches after the load: wait for it (bounded), put the
    // document back where it was, give that a moment, then show the page.
    const place = () => {
      onReady.current = null;
      postToPage(frame, { type: 'scroll-to', x: restore.x, y: restore.y });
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
}) {
  const spec = useMemo(() => ({ src, revision, doc, networkAllowed }), [src, revision, doc, networkAllowed]);
  const { front, back, loadedId, frontFrame, backFrame, frontLoaded, backLoaded } = useFrameBuffer(
    spec,
    sameFrameSource,
    page,
    revokesNetwork,
    true
  );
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
  const frameProps = { title, className, sandbox, referrerPolicy, allow: 'fullscreen' };
  return (
    <div className="visualize-frame-stack">
      <iframe
        key={front.id}
        ref={frontFrame}
        src={front.src}
        {...frameProps}
        {...embeddedPolicy(page, front)}
        onLoad={() => frontLoaded(front.id)}
      />
      {back ? (
        <iframe
          key={back.id}
          ref={backFrame}
          src={back.src}
          {...frameProps}
          {...embeddedPolicy(page, back)}
          className={`${className ?? ''} visualize-frame-pending`.trim()}
          aria-hidden="true"
          tabIndex={-1}
          onLoad={backLoaded}
        />
      ) : null}
    </div>
  );
}

export function PaneContent({
  pane,
  revision = 0,
  networkAllowed = false,
  onReady,
  media,
}: {
  pane: VisualizePaneView;
  revision?: number;
  networkAllowed?: boolean;
  onReady?(revision: number): void;
  /** A paired device's audio or video: which pane it is, how its URL is resolved again (a stream whose lease ended), and what
   *  shows a failure nothing renewed. */
  media?: { identity: string; renew(): Promise<unknown>; onError(): void };
}) {
  const doc = `${pane.target}\0${pane.version ?? ''}`;
  // A playing pane goes on where it was when its stream is replaced (a reconnect) or its lease renewed.
  const resume = useMediaResume(media?.identity ?? `${pane.target}\0${pane.url}`, {
    renew: media?.renew,
    onError: media?.onError,
  });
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
      />
    );
  }
  // PDFs and converted Office documents use Chromium's built-in viewer,
  // which a sandboxed frame would refuse.
  if (pane.kind === 'pdf' || pane.kind === 'document') {
    return (
      <BufferedFrame
        src={pane.url}
        revision={revision}
        doc={doc}
        page={false}
        title={pane.label}
        className="visualize-document-frame"
        onReady={onReady}
      />
    );
  }
  if (pane.kind === 'image') return <img src={pane.url} alt={pane.label} />;
  if (pane.kind === 'audio') {
    // biome-ignore lint/a11y/useMediaCaption: agent-produced media carries no caption track.
    return <audio ref={resume} src={pane.url} controls />;
  }
  // biome-ignore lint/a11y/useMediaCaption: agent-produced media carries no caption track.
  return <video ref={resume} src={pane.url} controls />;
}

/** Revoked outside network: the permissive page must not keep running while its replacement loads. */
export function revokesNetwork(shown: { networkAllowed: boolean }, next: { networkAllowed: boolean }): boolean {
  return shown.networkAllowed && !next.networkAllowed;
}

import { type ReactNode, useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from 'react';
import { createPortal } from 'react-dom';

import {
  conversationPaintAwaited,
  createBootSurfaceBarrier,
  markBootStage,
  onFirstConversationPaint,
} from './boot-metrics';
import { useBootFailure, useBootProgress, useBootUpdating } from './boot-progress';
import { isSshConnectionWindow } from './desktop-connection';
import { useLocalCoreLink, useLocalCoreLinkFailure } from './local-core-link';
import { ownScrollWrites } from './own-scroll-writes';
import { noteScrollJumpEvent } from './transcript-scroll-jump-log';
import { useStoredViewShown } from './RemoteConnectionBanner';
import { DesktopBootFailure, DesktopLoadingSurface } from './RendererRecovery';
import { t } from './i18n';
import { currentRemoteConnectionState, subscribeRemoteConnectionState } from './remote-connection-state';
import { connectionTimeline } from './remote-connection-timeline';
import { isRemoteHostRenderer } from './remote-ui-projection';
import { useCoverHeld } from './separate/cover';
import { releaseStartupReads } from './startup-reads';

const SURFACE_FONT_WAIT_MAX_MS = 300;
const STARTUP_SURFACE_FALLBACK_MS = 1_200;
const DESKTOP_BOOT_COVER_MAX_MS = 4_000;
const DESKTOP_BOOT_BRAND_FADE_MS = 100;

type StartupHost = typeof window & { __mixdogWindowShown?: boolean; __mixdogDesktopRevealed?: boolean };

/** The startup stagger only spaces the surfaces of the first screen. Electron
 *  ends it with its window-shown handshake; a relay browser (the phone) has no
 *  such event, so its boot reveal ends it — before, every surface it opened
 *  later (a sheet's editor, terminal, diff) waited out the 1.2s fallback. */
function startupWindowShown(host: StartupHost): boolean {
  return host.__mixdogWindowShown === true || (isRemoteHostRenderer() && host.__mixdogDesktopRevealed === true);
}

function useStartupSurfaceReady(startupDelayMs: number | undefined): boolean {
  const host = window as StartupHost;
  const [ready, setReady] = useState(() => startupDelayMs === undefined || startupWindowShown(host));
  useLayoutEffect(() => {
    if (ready || startupDelayMs === undefined) return undefined;
    let delayTimer = 0;
    let fallbackTimer = 0;
    let frame = 0;
    const activate = () => {
      window.removeEventListener('mixdog:window-shown', activate);
      window.clearTimeout(fallbackTimer);
      window.clearTimeout(delayTimer);
      // Electron emits mixdog:window-shown only after two visible composed
      // frames. A zero-delay gate is therefore already safe to reveal; adding
      // another RAF here only held the cold-start cover for a redundant frame.
      if ((startupDelayMs ?? 0) <= 0) {
        setReady(true);
        return;
      }
      delayTimer = window.setTimeout(() => {
        delayTimer = 0;
        frame = window.requestAnimationFrame(() => {
          frame = 0;
          setReady(true);
        });
      }, startupDelayMs);
    };
    if (host.__mixdogWindowShown) activate();
    else {
      window.addEventListener('mixdog:window-shown', activate, { once: true });
      // Browser/LAN clients have no Electron main process to emit the event.
      fallbackTimer = window.setTimeout(activate, STARTUP_SURFACE_FALLBACK_MS);
    }
    return () => {
      window.removeEventListener('mixdog:window-shown', activate);
      window.clearTimeout(delayTimer);
      window.clearTimeout(fallbackTimer);
      if (frame) window.cancelAnimationFrame(frame);
    };
  }, [ready, startupDelayMs]);
  return ready;
}

/** Mount a heavy surface only while it is visible. */
export function DeferredPersistentSurface({
  active,
  startupDelayMs,
  fallback = null,
  children,
}: {
  active: boolean;
  startupDelayMs?: number;
  fallback?: ReactNode;
  children: ReactNode;
}) {
  const startupReady = useStartupSurfaceReady(startupDelayMs);
  if (!active) return null;
  return startupReady ? children : fallback;
}

export function scheduleStableSurfaceCommit(commit: () => void): () => void {
  let cancelled = false;
  let frame = 0;
  let fontTimer = 0;
  const now = () => (typeof performance === 'undefined' ? Date.now() : performance.now());
  const requestFrame =
    typeof window.requestAnimationFrame === 'function'
      ? window.requestAnimationFrame.bind(window)
      : (callback: FrameRequestCallback) => window.setTimeout(() => callback(now()), 16);
  const cancelFrame =
    typeof window.cancelAnimationFrame === 'function'
      ? window.cancelAnimationFrame.bind(window)
      : window.clearTimeout.bind(window);
  const nextFrame = () =>
    new Promise<void>((resolve) => {
      frame = requestFrame(() => {
        frame = 0;
        resolve();
      });
    });
  void (async () => {
    // First let the hidden incoming surface run layout and request every font
    // subset it actually uses. FontFaceSet.ready called before that frame only
    // observes the outgoing surface and still permits a late metric swap.
    await nextFrame();
    if (cancelled) return;
    try {
      const fontsReady = document.fonts?.ready;
      if (fontsReady) {
        await Promise.race([
          Promise.resolve(fontsReady).catch(() => undefined),
          new Promise<void>((resolve) => {
            fontTimer = window.setTimeout(resolve, SURFACE_FONT_WAIT_MAX_MS);
          }),
        ]);
      }
    } catch {
      /* font readiness remains a cosmetic guard */
    }
    if (fontTimer) {
      window.clearTimeout(fontTimer);
      fontTimer = 0;
    }
    if (cancelled) return;
    // Two composed frames keep style/layout/paint from leaking into the
    // visible swap. The outgoing surface stays intact until this callback.
    await nextFrame();
    if (cancelled) return;
    await nextFrame();
    if (!cancelled) commit();
  })();
  return () => {
    cancelled = true;
    if (frame) cancelFrame(frame);
    if (fontTimer) window.clearTimeout(fontTimer);
  };
}

/** The shared loader delay (18-surface-states.css `.desktop-loading-surface--delayed`). */
const SURFACE_LOADER_DELAY_MS = 600;
/** A loader that has begun to show stays this long, so a load ending just
 *  past the delay never blinks it in and straight out. */
const SURFACE_LOADER_MIN_SHOWN_MS = 300;

const surfaceNow = () => (typeof performance === 'undefined' ? Date.now() : performance.now());

/** Runs the style and layout pass the next frame would, so the incoming
 *  surface requests every font subset it uses now; true when none is left
 *  to load. */
function fontsSettledAfterLayout(content: HTMLElement | null): boolean {
  void content?.getBoundingClientRect();
  const fonts = document.fonts;
  return !fonts || fonts.status === 'loaded';
}

function useStableSurfaceReveal(
  ready: boolean,
  transitionKey: string | number = '',
  fresh?: { current: HTMLElement | null }
): boolean {
  const [reveal, setReveal] = useState(() => ({
    key: transitionKey,
    revealed: ready,
    since: surfaceNow(),
  }));
  const sameKey = Object.is(reveal.key, transitionKey);
  const revealed = sameKey ? reveal.revealed : ready;
  useLayoutEffect(() => {
    if (!sameKey) {
      setReveal({ key: transitionKey, revealed: ready, since: surfaceNow() });
      return undefined;
    }
    if (!ready || reveal.revealed) return undefined;
    const commit = () =>
      setReveal((current) => (Object.is(current.key, transitionKey) ? { ...current, revealed: true } : current));
    const elapsed = surfaceNow() - reveal.since;
    // Ready while its loader is still unseen: the hidden surface is all the
    // frame shows, so the composed-frame settle would only lengthen a blank.
    if (fresh && elapsed < SURFACE_LOADER_DELAY_MS && fontsSettledAfterLayout(fresh.current)) {
      commit();
      return undefined;
    }
    const held = SURFACE_LOADER_DELAY_MS + SURFACE_LOADER_MIN_SHOWN_MS - elapsed;
    if (fresh && elapsed >= SURFACE_LOADER_DELAY_MS && held > 0) {
      let cancelSettle = () => {};
      const timer = window.setTimeout(() => {
        cancelSettle = scheduleStableSurfaceCommit(commit);
      }, held);
      return () => {
        window.clearTimeout(timer);
        cancelSettle();
      };
    }
    return scheduleStableSurfaceCommit(commit);
  }, [ready, reveal.revealed, reveal.since, sameKey, transitionKey, fresh]);
  return revealed;
}

/** A warm revisit reveals its transcript within a few frames; only a hold that
 *  outlasts this grace puts the cover back. */
export const SURFACE_HOLD_GRACE_MS = 300;

type SurfaceHoldSignal = {
  get(): boolean;
  set(hold: boolean): void;
  subscribe(listener: () => void): () => void;
};

export function createSurfaceHoldSignal(): SurfaceHoldSignal {
  let hold = false;
  const listeners = new Set<() => void>();
  return {
    get: () => hold,
    set: (next) => {
      if (next === hold) return;
      hold = next;
      for (const listener of [...listeners]) listener();
    },
    subscribe: (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };
}

const NO_HOLD = createSurfaceHoldSignal();

function useSurfaceHold(hold: boolean): boolean {
  const [holding, setHolding] = useState(false);
  useLayoutEffect(() => {
    if (!hold) {
      setHolding(false);
      return undefined;
    }
    const timer = window.setTimeout(() => setHolding(true), SURFACE_HOLD_GRACE_MS);
    return () => window.clearTimeout(timer);
  }, [hold]);
  return hold && holding;
}

/**
 * Keep the complete workbench mounted at final geometry behind one opaque
 * cover. Visible descendants register their real data/DOM readiness through
 * boot-metrics; the cover leaves once the app prerequisites and every
 * registered surface have survived composed frames.
 */
export function DesktopBootGate({
  ready,
  enabled = true,
  label = t('Starting Mixdog…'),
  children,
}: {
  ready: boolean;
  enabled?: boolean;
  label?: string;
  children: ReactNode;
}) {
  const remote = isRemoteHostRenderer();
  const connectionState = useSyncExternalStore(
    subscribeRemoteConnectionState,
    currentRemoteConnectionState,
    () => null
  );
  const coreLink = useLocalCoreLink();
  const linkFailure = useLocalCoreLinkFailure();
  const bootProgress = useBootProgress();
  const bootFailure = useBootFailure();
  const bootUpdating = useBootUpdating();
  // What this phone stored of its last view needs no connection to be looked at (remote-stored-view.ts).
  const storedView = useStoredViewShown();
  // A window with a local core waits for its link to open; one whose first open failed keeps the cover, which says why.
  const connectionReady = remote
    ? connectionState === 'connected' || storedView
    : coreLink === 'open' || coreLink === 'none';
  const barrierRef = useRef<ReturnType<typeof createBootSurfaceBarrier> | null>(null);
  barrierRef.current ||= createBootSurfaceBarrier();
  const barrier = barrierRef.current;
  const surfaces = useSyncExternalStore(barrier.subscribe, barrier.getSnapshot, barrier.getSnapshot);
  // A start over a stored view waits for its conversation alone: the other surfaces (editors, usage, model controls) fill in
  // once the PC is there, also when it is before the cover has left.
  const startedStored = useRef(false);
  startedStored.current ||= storedView;
  const surfacesReady = startedStored.current
    ? !surfaces.pendingKeys.some((id) => id.startsWith('conversation:'))
    : surfaces.pending === 0;
  const windowShown = useStartupSurfaceReady(0);
  const [armed, setArmed] = useState(!enabled && !remote);
  const [timedOut, setTimedOut] = useState(false);
  const [handoffComplete, setHandoffComplete] = useState(!enabled && !remote);
  const [coverLeaving, setCoverLeaving] = useState(false);
  const revealRequested =
    connectionReady &&
    ((!enabled && !remote) ||
      (!remote && timedOut) ||
      // Surface barriers resolve after their first real paint. The opaque cover
      // can begin fading immediately; main's later two-visible-frame signal still
      // owns deferred prewarms, but does not serialize the visual handoff.
      (armed && ready && surfacesReady));
  // Generic surface switches wait for fonts plus three composed frames. Every
  // boot surface has already crossed the paint barrier above, and the cover
  // itself still fades out, so repeating that sequence only extends the splash.
  const [revealed, setRevealed] = useState(!enabled && !remote);

  useLayoutEffect(() => {
    if ((enabled || remote) && !armed) setArmed(true);
  }, [armed, enabled, remote]);
  useEffect(() => {
    if (revealRequested && !revealed) setRevealed(true);
  }, [revealRequested, revealed]);
  useEffect(() => {
    if (remote || !enabled || !windowShown || revealed || coreLink === 'opening' || coreLink === 'failed')
      return undefined;
    const timer = window.setTimeout(() => setTimedOut(true), DESKTOP_BOOT_COVER_MAX_MS);
    return () => window.clearTimeout(timer);
  }, [remote, enabled, revealed, windowShown, coreLink]);
  useEffect(() => {
    if (timedOut) {
      markBootStage('desktop-boot-timeout', surfaces.pendingKeys.join(','));
    }
  }, [surfaces.pendingKeys, timedOut]);
  useEffect(() => {
    if (!revealed || handoffComplete) return undefined;
    // A connection lost during the brand fade must not expose the workspace.
    if (!revealRequested) {
      setCoverLeaving(false);
      return undefined;
    }
    if (window.matchMedia?.('(prefers-reduced-motion: reduce)').matches) {
      setHandoffComplete(true);
      return undefined;
    }
    setCoverLeaving(true);
    const timer = window.setTimeout(() => setHandoffComplete(true), DESKTOP_BOOT_BRAND_FADE_MS);
    return () => window.clearTimeout(timer);
  }, [handoffComplete, revealed, revealRequested]);
  useEffect(() => {
    if (!revealed) return;
    barrier.seal();
    (window as typeof window & { __mixdogDesktopRevealed?: boolean }).__mixdogDesktopRevealed = true;
    markBootStage('desktop-revealed', timedOut ? 'timeout' : 'ready');
  }, [barrier, revealed, timedOut]);
  useEffect(() => () => barrier.dispose(), [barrier]);
  useEffect(() => {
    // Over a stored view the reads would only queue up before the PC's own first state.
    if (!handoffComplete || storedView) return undefined;
    // A timed-out cover hands off a usable workspace whose transcript may never paint; one with no conversation
    // surface on the way (a restored file alone) has none to wait for.
    if (timedOut || !conversationPaintAwaited()) {
      releaseStartupReads();
      return undefined;
    }
    return onFirstConversationPaint(releaseStartupReads);
  }, [handoffComplete, storedView, timedOut]);
  useEffect(() => {
    if (remote && handoffComplete) connectionTimeline()?.coverHidden(conversationPaintAwaited());
  }, [handoffComplete, remote]);
  useEffect(
    () => (remote ? onFirstConversationPaint(() => connectionTimeline()?.conversationPainted()) : undefined),
    [remote]
  );

  const gateRef = useRef<HTMLDivElement>(null);
  const [brandSettled, setBrandSettled] = useState(false);
  useEffect(() => {
    if (!handoffComplete || brandSettled) return undefined;
    let live = true;
    const fades = (gateRef.current?.getAnimations?.({ subtree: true }) ?? []).filter(
      (animation) =>
        (animation as Animation & { animationName?: string }).animationName === 'desktop-boot-brand-in' &&
        (animation.effect as KeyframeEffect | null)?.target?.classList.contains('welcome-logo')
    );
    void Promise.allSettled(fades.map((fade) => fade.finished)).then(() => {
      if (live) setBrandSettled(true);
    });
    return () => {
      live = false;
    };
  }, [handoffComplete, brandSettled]);
  const brandHandoff = enabled ? 'desktop' : 'browser';
  // A launch main stopped after the window opened (the core ended the same way twice, or is blocked) has no reconnect to wait for.
  // The report is of this PC's core: a server window's link is to its server's core, which the report says nothing of.
  const failedAfterLoad = handoffComplete && bootFailure !== null && coreLink !== 'open' && !isSshConnectionWindow();
  let bootCoverBody: ReactNode = null;
  if (failedAfterLoad) {
    bootCoverBody = <DesktopBootFailure failure={bootFailure} reload={false} />;
  } else if (!handoffComplete) {
    if (bootUpdating && coreLink !== 'open') {
      bootCoverBody = (
        <DesktopLoadingSurface label={t('Installing the update…')} brand caption={t('Installing the update…')} />
      );
    } else if (bootFailure && coreLink !== 'open') {
      bootCoverBody = <DesktopBootFailure failure={bootFailure} />;
    } else if (coreLink === 'failed') {
      bootCoverBody = <DesktopBootFailure failure={{ message: linkFailure, stderrPath: null, blocked: null }} />;
    } else {
      bootCoverBody = <DesktopLoadingSurface label={label} brand progress={bootProgress} />;
    }
  }
  return (
    <div
      ref={gateRef}
      className={handoffComplete ? 'desktop-boot-gate' : 'desktop-boot-gate is-booting'}
      data-ready={handoffComplete ? 'true' : 'false'}
      data-leaving={coverLeaving ? 'true' : undefined}
      data-brand-handoff={handoffComplete && !brandSettled ? brandHandoff : undefined}
      data-timeout={timedOut ? 'true' : undefined}
      data-pending={enabled && !handoffComplete ? surfaces.pending : undefined}
    >
      <div
        className="desktop-boot-gate-content"
        inert={!handoffComplete || failedAfterLoad ? true : undefined}
        aria-hidden={!handoffComplete || failedAfterLoad ? true : undefined}
      >
        {children}
      </div>
      {(!handoffComplete || failedAfterLoad) && (
        <div className="desktop-boot-cover" data-leaving={coverLeaving && !failedAfterLoad ? 'true' : undefined}>
          {/* Every start ends in the workspace or here: the update's quit, a start that failed (main's confirmed failure, or this
              window's own first open that gave up) with why and a way out, or the wait with what the core is doing. */}
          {bootCoverBody}
        </div>
      )}
    </div>
  );
}

/**
 * Mount a cold surface behind an opaque, geometry-stable cover and reveal it
 * only after data/DOM readiness has survived two composed frames. Ready while
 * its delayed loader is still unseen, with no font left to load, it shows in
 * that commit: there is nothing on screen yet to protect; a loader that has
 * begun to show stays its minimum. A `fallback` stands in for the surface
 * itself, so it always keeps the plain settle.
 */
export function PaneSurfaceGate({
  ready,
  label,
  transitionKey,
  fallback,
  onRevealedChange,
  children,
}: {
  ready: boolean;
  label: string;
  transitionKey?: string | number;
  fallback?: ReactNode;
  /** The content became (in)visible. Hidden content cannot take focus, so a
   *  surface that wants the keyboard asks again once it is revealed. */
  onRevealedChange?(revealed: boolean): void;
  children: ReactNode;
}) {
  const contentRef = useRef<HTMLDivElement>(null);
  const revealed = useStableSurfaceReveal(ready, transitionKey, fallback ? undefined : contentRef);
  useCoverHeld(!revealed);
  const onRevealedChangeRef = useRef(onRevealedChange);
  onRevealedChangeRef.current = onRevealedChange;
  useLayoutEffect(() => {
    onRevealedChangeRef.current?.(revealed);
  }, [revealed]);
  return (
    <div className="pane-surface-gate" data-ready={revealed ? 'true' : 'false'}>
      <div className="pane-surface-gate-content" ref={contentRef} aria-hidden={revealed ? undefined : true}>
        {children}
      </div>
      {!revealed &&
        (fallback ? (
          <div className="pane-surface-placeholder">{fallback}</div>
        ) : (
          <DesktopLoadingSurface label={label} />
        ))}
    </div>
  );
}

/** Overlay form for layout-sensitive trees (Conversation/virtualizer) that
 * must remain a direct child of their existing flex container. */
export function PaneSurfaceCover({
  ready,
  label,
  transitionKey,
  hold = false,
  holdSignal = NO_HOLD,
  revealOnReady = false,
}: {
  ready: boolean;
  label: string;
  transitionKey?: string | number;
  /** The covered content is hidden again (a revisit awaiting its reveal)
   *  although this surface key already latched revealed. The cover returns
   *  once the hold outlasts a warm settle, so a reveal within a few frames
   *  never flashes it. */
  hold?: boolean;
  /** The same hold, reported by the covered content without rendering the
   *  cover's owner. */
  holdSignal?: SurfaceHoldSignal;
  /** `ready` already means settled, composed content (the conversation's
   *  entry reveal waits for stable rows, fonts and dock chrome): the cover
   *  leaves in that commit. The generic font and composed-frame settle on top
   *  held the cover over the first messages for several more frames. */
  revealOnReady?: boolean;
}) {
  const revealed = useStableSurfaceReveal(ready, transitionKey);
  // A cover that has not gone yet has nothing to come back for.
  const heldAgain = () => (ready || revealed) && holdSignal.get();
  const signalled = useSyncExternalStore(holdSignal.subscribe, heldAgain, heldAgain);
  const holding = useSurfaceHold(hold || signalled);
  const covers = holding || !(revealed || (revealOnReady && ready));
  useCoverHeld(covers);
  if (!covers) return null;
  return (
    <div className="pane-surface-cover">
      {/* A pane-sized cover that stays mute is indistinguishable from a broken
          surface once the load runs long.
          The boot mark carries the wait; the shared delay keeps warm loads
          silent, so it only ever appears when the load is actually slow. */}
      <DesktopLoadingSurface label={label} brand delayed />
    </div>
  );
}

type PersistentSurfaceScroll = { top: number; left: number };

/** Saved scroll offsets that never keep their element alive: offsets are keyed weakly and the elements to restore are `WeakRef`s, dropped where the set is already walked. */
export class PersistentScrollOffsets {
  private offsets = new WeakMap<Element, PersistentSurfaceScroll>();
  private refOf = new WeakMap<Element, WeakRef<Element>>();
  private live = new Set<WeakRef<Element>>();

  set(element: Element, offset: PersistentSurfaceScroll): void {
    this.sweep();
    if (!this.refOf.has(element)) {
      const ref = new WeakRef(element);
      this.refOf.set(element, ref);
      this.live.add(ref);
    }
    this.offsets.set(element, offset);
  }

  /** The elements still alive with their offsets; dead refs are dropped on the way. */
  entries(): Array<[Element, PersistentSurfaceScroll]> {
    const found: Array<[Element, PersistentSurfaceScroll]> = [];
    for (const ref of this.live) {
      const element = ref.deref();
      const offset = element && this.offsets.get(element);
      if (offset && element) found.push([element, offset]);
      else this.live.delete(ref);
    }
    return found;
  }

  get size(): number {
    return this.live.size;
  }

  private sweep(): void {
    for (const ref of this.live) if (!ref.deref()) this.live.delete(ref);
  }
}

/**
 * Relocate the portal host without losing the scroll/focus state its surfaces
 * depend on. `appendChild` detaches the subtree first, which resets every
 * scroller inside it to 0 and drops DOM focus — a moved pane's virtualized
 * transcript then painted blank, because the viewport snapped to 0 while the
 * virtual core kept rendering rows at its previous offset. `moveBefore` moves
 * the subtree atomically where available; the explicit restore covers the
 * fallback path and anything the atomic move does not carry.
 */
function movePersistentPaneHost(host: HTMLElement, target: HTMLElement, scrollOffsets: PersistentScrollOffsets): void {
  const focused = document.activeElement;
  const refocus = focused instanceof HTMLElement && host.contains(focused) ? focused : null;
  const mover = target as HTMLElement & {
    moveBefore?: (node: Node, child: Node | null) => void;
  };
  let moved = false;
  if (host.isConnected && typeof mover.moveBefore === 'function') {
    try {
      mover.moveBefore(host, null);
      moved = true;
    } catch {
      // State-preserving moves are a fast path only.
    }
  }
  if (!moved) target.appendChild(host);
  for (const [element, offset] of scrollOffsets.entries()) {
    if (!host.contains(element)) continue;
    // The saved offset trails by up to a frame: a transcript that pinned its end since must not read it as its reader's.
    if (element.scrollTop !== offset.top) {
      noteScrollJumpEvent('pane-restore', undefined, element.scrollTop, offset.top);
      ownScrollWrites(element, () => (element.scrollTop = offset.top));
    }
    if (element.scrollLeft !== offset.left) element.scrollLeft = offset.left;
  }
  if (refocus && document.activeElement !== refocus) {
    refocus.focus({ preventScroll: true });
  }
}

function applyPersistentHostState(host: HTMLElement, retained: boolean, preparing: boolean, outgoing: boolean): void {
  host.toggleAttribute('data-retained', retained);
  host.toggleAttribute('data-preparing', preparing);
  host.inert = retained || outgoing || preparing;
  if (retained || preparing) host.setAttribute('aria-hidden', 'true');
  else host.removeAttribute('aria-hidden');
}

/** First portal child so host presentation attributes (`data-retained`,
 *  `data-preparing`, `inert`, `aria-hidden`) land before any child layout
 *  effect measures the surface. */
function PersistentHostAttributes({
  host,
  retained,
  preparing,
  outgoing,
}: {
  host: HTMLElement;
  retained: boolean;
  preparing: boolean;
  outgoing: boolean;
}) {
  useLayoutEffect(() => {
    applyPersistentHostState(host, retained, preparing, outgoing);
  }, [host, retained, preparing, outgoing]);
  return null;
}

/**
 * A fixed DOM host whose React subtree survives moving between pane slots.
 * Moving the host node keeps the terminal portal live and avoids remounting
 * Studio/xterm/diff state when the binary pane layout is reshaped.
 */
export function PersistentPanePortal({
  targetId,
  className = '',
  retained = false,
  preparing = false,
  outgoing = false,
  parked = false,
  onPointerDownCapture,
  owner = '',
  children,
}: {
  targetId: string;
  /** The surface's owner key: one host per owner in a slot. A host an
   *  earlier mount of the same owner left behind (a hot reload that remounted
   *  this component) is removed on attach, so two copies never paint over
   *  each other. */
  owner?: string;
  className?: string;
  /** Kept mounted but neither painted nor interactive (`data-retained`):
   *  its layout, scroll offsets and rows survive for an instant return. */
  retained?: boolean;
  /** Laid out unseen (`data-preparing`) until the surface signals ready. */
  preparing?: boolean;
  /** Shown while the incoming surface prepares; takes no input. */
  outgoing?: boolean;
  /** Its slot is gone, and it stays where it is: the slot that takes it back renders this again. */
  parked?: boolean;
  onPointerDownCapture?: (event: PointerEvent) => void;
  children: ReactNode;
}) {
  const [host] = useState(() => {
    const element = document.createElement('div');
    element.className = `persistent-pane-surface${className ? ` ${className}` : ''}`;
    return element;
  });
  useLayoutEffect(() => {
    applyPersistentHostState(host, retained, preparing, outgoing);
  }, [host, retained, preparing, outgoing]);
  const [attached, setAttached] = useState(false);
  const [scrollOffsets] = useState(() => new PersistentScrollOffsets());
  const settleScrollOffsets = useRef<() => void>(() => {});
  useLayoutEffect(() => {
    const scrolled = new Set<Element>();
    let frame = 0;
    const settle = () => {
      if (frame) window.cancelAnimationFrame(frame);
      frame = 0;
      for (const element of scrolled) {
        if (!element.isConnected || !host.contains(element)) continue;
        scrollOffsets.set(element, { top: element.scrollTop, left: element.scrollLeft });
      }
      scrolled.clear();
    };
    // At most one read per frame, at the frame's own style point (not inside
    // each scroll event), so the saved offset trails a live scroll by at most
    // a frame: a slot removed mid-scroll still restores the latest position.
    const note = (event: Event) => {
      const element = event.target;
      if (!(element instanceof Element)) return;
      scrolled.add(element);
      if (!frame) frame = window.requestAnimationFrame(settle);
    };
    const end = (event: Event) => {
      if (event.target instanceof Element) scrolled.add(event.target);
      settle();
    };
    settleScrollOffsets.current = settle;
    // scroll/scrollend do not bubble; capture listeners on the host still see
    // every scroller inside the portal subtree.
    host.addEventListener('scroll', note, { capture: true, passive: true });
    host.addEventListener('scrollend', end, { capture: true, passive: true });
    return () => {
      scrolled.clear();
      settleScrollOffsets.current = () => {};
      if (frame) window.cancelAnimationFrame(frame);
      host.removeEventListener('scroll', note, { capture: true });
      host.removeEventListener('scrollend', end, { capture: true });
    };
  }, [host, scrollOffsets]);
  useLayoutEffect(() => {
    let observer: MutationObserver | null = null;
    const attachToTarget = (): boolean => {
      const target = document.getElementById(targetId);
      if (!target) return false;
      if (host.parentElement !== target) {
        // A scroll still in flight is read before the move detaches it.
        if (host.isConnected) settleScrollOffsets.current();
        movePersistentPaneHost(host, target, scrollOffsets);
      }
      if (owner) {
        host.dataset.owner = owner;
        for (const stale of target.querySelectorAll<HTMLElement>(':scope > .persistent-pane-surface')) {
          if (stale !== host && stale.dataset.owner === owner) stale.remove();
        }
      }
      // Portal children run their layout effects before their owner's layout
      // effect. Keep a fresh surface unmounted until its host is physically in
      // the pane, otherwise Conversation can measure the detached intrinsic box
      // and temporarily collapse its transcript above the composer.
      if (!attached && host.parentElement === target) setAttached(true);
      return host.parentElement === target;
    };
    if (attachToTarget() || parked) return undefined;
    // A fresh utility can be registered before its empty pane commits the
    // matching slot. Without another React render the detached host would stay
    // unmounted forever, so attach as soon as that target enters the document.
    observer = new window.MutationObserver(() => {
      if (!attachToTarget()) return;
      observer?.disconnect();
      observer = null;
    });
    observer.observe(document.documentElement, { childList: true, subtree: true });
    return () => observer?.disconnect();
  });
  // React portal events follow the owner tree, not this host's physical DOM
  // ancestry. Listen on the host itself so clicking Studio/xterm/diff inside
  // an unfocused pane still routes focus to the pane that visibly contains it.
  useLayoutEffect(() => {
    if (!onPointerDownCapture) return undefined;
    host.addEventListener('pointerdown', onPointerDownCapture, true);
    return () => host.removeEventListener('pointerdown', onPointerDownCapture, true);
  }, [host, onPointerDownCapture]);
  useLayoutEffect(() => () => host.remove(), [host]);
  return attached
    ? createPortal(
        <>
          <PersistentHostAttributes host={host} retained={retained} preparing={preparing} outgoing={outgoing} />
          {children}
        </>,
        host
      )
    : null;
}

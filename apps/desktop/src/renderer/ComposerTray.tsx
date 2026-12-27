import { type CSSProperties, type ReactNode, type RefObject, useCallback, useLayoutEffect, useRef } from 'react';
import { useReducedMotion } from './avatar-motion';
import { SLOT_HEIGHT, SLOT_MOTION } from './composer-island-layout';
import { useSurfaceActive } from './surface-activity';

/** A box let go to its own height, rounded as the hold rounds it. An engine without calc-size() drops it: auto. */
const OWN_HEIGHT = 'calc-size(auto, round(size, 1px))';
/** What an eased box mounts with (useEasedHeight's `body`'s parent). */
export const EASED_BOX_STYLE: CSSProperties = { height: OWN_HEIGHT };

/** A keystroke's edit (typed, deleted, an IME step), as against a block pasted or dropped in: its line lands at once. */
export function typedInput(inputType: string | undefined): boolean {
  if (!inputType) return false;
  if (/^insert(FromPaste|FromDrop|FromYank|ReplacementText)/.test(inputType)) return false;
  if (/^delete(ByCut|ByDrag)/.test(inputType)) return false;
  return inputType.startsWith('insert') || inputType.startsWith('delete');
}

/** Eases the height of `body`'s parent to `body`'s own border-box height on the island slot's motion, so the dock it
 *  sits in changes height continuously and the transcript's tail rides it. `scope` (session switch) and `snapKey`
 *  (submit/promotion) take the body's height at once; reduced motion or an inactive surface leaves the box to its
 *  content. The returned `follow` lets the next change land with the body's own layout (a keystroke: the caret's line
 *  never waits on a motion); `laidOut`: the change is already the body's, and one that keeps its height is left alone. */
export function useEasedHeight(
  body: RefObject<HTMLElement | null>,
  scope: string,
  snapKey?: string | number
): (laidOut?: boolean) => void {
  const active = useSurfaceActive();
  const reduced = useReducedMotion();
  const follow = useRef<(laidOut?: boolean) => void>(() => {});
  // biome-ignore lint/correctness/useExhaustiveDependencies: scope (session switch) and snapKey (submit/promotion) discard the previous measured height without remounting the body
  useLayoutEffect(() => {
    if (!active) return;
    const content = body.current;
    const box = content?.parentElement;
    if (!content || !box) return;
    const drop = () => {
      box.style.removeProperty(SLOT_HEIGHT);
      box.style.removeProperty('height');
    };
    if (reduced || typeof ResizeObserver !== 'function' || typeof box.animate !== 'function') {
      drop();
      return;
    }
    let { width, height } = content.getBoundingClientRect();
    let motion: Animation | undefined;
    let following = 0;
    let live = true;
    const stop = () => {
      if (motion) {
        motion.onfinish = null;
        motion.cancel();
      }
      motion = undefined;
      box.removeAttribute('data-motion');
    };
    // The inset observer must never see the new natural height before the first frame of the transition. Whole pixels,
    // at rest and in motion alike, so the dock top lands on one and the end-pinned tail stays on its 24px.
    const hold = () => {
      if (following) window.cancelAnimationFrame(following);
      following = 0;
      box.style.height = `round(var(${SLOT_HEIGHT}), 1px)`;
    };
    const release = () => {
      box.style.removeProperty('height');
      box.style.height = OWN_HEIGHT;
    };
    // Mounted hidden (under a docked card), it holds nothing: the observer holds it once it shows.
    if (width || height) {
      box.style.setProperty(SLOT_HEIGHT, `${height}px`);
      // Let go, it already stands at the height the hold gives it. The hold waits for the commit to end: written here,
      // the next box of the dock would lay the page out again to read its own.
      if (box.style.height) {
        queueMicrotask(() => {
          if (live && !following) hold();
        });
      } else hold();
    } else drop();
    // Released before the change is laid out, so the dock and the transcript's inset take it in that same layout; held
    // again once it has been (by the observer, or two frames on when the height did not change), so a keystroke that
    // keeps the line count moves nothing (#679).
    follow.current = (laidOut) => {
      // Read before anything else dirties the page: this layout is the frame's own, not one more.
      if (laidOut && !motion && Math.abs(content.getBoundingClientRect().height - height) < 0.5) return;
      stop();
      if (following) window.cancelAnimationFrame(following);
      release();
      following = window.requestAnimationFrame(() => {
        following = window.requestAnimationFrame(hold);
      });
    };
    const observer = new ResizeObserver(([entry]) => {
      const border = entry.borderBoxSize?.[0];
      const next = border ? { width: border.inlineSize, height: border.blockSize } : entry.contentRect;
      if (next.height === height && next.width === width) return;
      const from = motion ? box.getBoundingClientRect().height : height;
      const resize = next.width !== width;
      const followed = following !== 0;
      width = next.width;
      height = next.height;
      stop();
      // Hidden (a docked card takes the composer's place): no height is held for it, so it shows again at its own in
      // the layout that shows it, where the island and the dock measure it.
      if (!width && !height) {
        if (following) window.cancelAnimationFrame(following);
        following = 0;
        box.style.removeProperty('height');
        return;
      }
      box.style.setProperty(SLOT_HEIGHT, `${height}px`);
      if (followed || !box.style.height) hold();
      if (
        followed ||
        resize ||
        Math.abs(from - height) < 1 ||
        box.closest('[data-transcript-entering="true"], [data-preparing]')
      ) {
        return;
      }
      box.setAttribute('data-motion', '');
      motion = box.animate([{ [SLOT_HEIGHT]: `${from}px` }, { [SLOT_HEIGHT]: `${height}px` }], SLOT_MOTION);
      motion.onfinish = stop;
    });
    observer.observe(content, { box: 'border-box' });
    return () => {
      live = false;
      follow.current = () => {};
      if (following) window.cancelAnimationFrame(following);
      observer.disconnect();
      stop();
      release();
    };
  }, [body, scope, snapKey, active, reduced]);
  return useCallback((laidOut?: boolean) => follow.current(laidOut), []);
}

export function ComposerTray({
  scope,
  snapKey,
  children,
}: {
  scope: string;
  /** Changing this resets the tracked height to the tray's natural size immediately without animating or remounting. */
  snapKey?: string | number;
  children: ReactNode;
}) {
  const body = useRef<HTMLDivElement>(null);
  useEasedHeight(body, scope, snapKey);
  return (
    <div className="composer-tray" style={EASED_BOX_STYLE}>
      <div ref={body} className="composer-tray-body">
        {children}
      </div>
    </div>
  );
}

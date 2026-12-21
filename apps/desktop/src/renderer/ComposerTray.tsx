import { type ReactNode, type RefObject, useCallback, useLayoutEffect, useRef } from 'react';
import { useReducedMotion } from './avatar-motion';
import { SLOT_HEIGHT, SLOT_MOTION } from './composer-island-layout';
import { useSurfaceActive } from './surface-activity';

/** Eases the height of `body`'s parent to `body`'s own border-box height on the island slot's motion, so the dock it
 *  sits in changes height continuously and the transcript's tail rides it. `scope` (session switch) and `snapKey`
 *  (submit/promotion) take the body's height at once; reduced motion or an inactive surface leaves the box to its
 *  content. The returned `follow` lets the next change land with the body's own layout (a keystroke: the caret's line
 *  never waits on a motion). */
export function useEasedHeight(
  body: RefObject<HTMLElement | null>,
  scope: string,
  snapKey?: string | number
): () => void {
  const active = useSurfaceActive();
  const reduced = useReducedMotion();
  const follow = useRef(() => {});
  // biome-ignore lint/correctness/useExhaustiveDependencies: scope (session switch) and snapKey (submit/promotion) discard the previous measured height without remounting the body
  useLayoutEffect(() => {
    const content = body.current;
    const box = content?.parentElement;
    if (
      !active ||
      reduced ||
      !content ||
      !box ||
      typeof ResizeObserver !== 'function' ||
      typeof box.animate !== 'function'
    )
      return;
    let { width, height } = content.getBoundingClientRect();
    let motion: Animation | undefined;
    let following = 0;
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
    // Mounted hidden (under a docked card), it holds nothing: the observer holds it once it shows.
    if (width || height) {
      box.style.setProperty(SLOT_HEIGHT, `${height}px`);
      hold();
    }
    // Released before the change is laid out, so the dock and the transcript's inset take it in that same layout; held
    // again once it has been (by the observer, or two frames on when the height did not change). Released to its own
    // height rounded as the hold rounds it, so a keystroke that keeps the line count moves nothing (#679).
    follow.current = () => {
      stop();
      if (following) window.cancelAnimationFrame(following);
      // An engine without calc-size() drops the write and is left released to auto.
      box.style.removeProperty('height');
      box.style.height = 'calc-size(auto, round(size, 1px))';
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
      follow.current = () => {};
      if (following) window.cancelAnimationFrame(following);
      observer.disconnect();
      stop();
      box.style.removeProperty(SLOT_HEIGHT);
      box.style.removeProperty('height');
    };
  }, [body, scope, snapKey, active, reduced]);
  return useCallback(() => follow.current(), []);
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
    <div className="composer-tray">
      <div ref={body} className="composer-tray-body">
        {children}
      </div>
    </div>
  );
}

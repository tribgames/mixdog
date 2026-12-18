import { type ReactNode, useLayoutEffect, useRef } from 'react';
import { useReducedMotion } from './avatar-motion';
import { SLOT_HEIGHT, SLOT_MOTION } from './composer-island-layout';
import { useSurfaceActive } from './surface-activity';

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
  const active = useSurfaceActive();
  const reduced = useReducedMotion();
  // biome-ignore lint/correctness/useExhaustiveDependencies: scope (session switch) and snapKey (submit/promotion) discard the previous tray's measured height without remounting its children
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
    const stop = () => {
      if (motion) {
        motion.onfinish = null;
        motion.cancel();
      }
      motion = undefined;
      box.removeAttribute('data-motion');
    };
    // The inset observer must never see the new natural height before the first frame of the transition.
    box.style.setProperty(SLOT_HEIGHT, `${height}px`);
    box.style.height = `round(var(${SLOT_HEIGHT}), 1px)`;
    const observer = new ResizeObserver(([entry]) => {
      const next = entry.contentRect;
      if (next.height === height && next.width === width) return;
      const from = motion ? box.getBoundingClientRect().height : height;
      const resize = next.width !== width;
      width = next.width;
      height = next.height;
      stop();
      box.style.setProperty(SLOT_HEIGHT, `${height}px`);
      if (resize || Math.abs(from - height) < 1 || box.closest('[data-transcript-entering="true"], [data-preparing]')) {
        return;
      }
      box.setAttribute('data-motion', '');
      motion = box.animate([{ [SLOT_HEIGHT]: `${from}px` }, { [SLOT_HEIGHT]: `${height}px` }], SLOT_MOTION);
      motion.onfinish = stop;
    });
    observer.observe(content);
    return () => {
      observer.disconnect();
      stop();
      box.style.removeProperty(SLOT_HEIGHT);
      box.style.removeProperty('height');
    };
  }, [scope, snapKey, active, reduced]);
  return (
    <div className="composer-tray">
      <div ref={body} className="composer-tray-body">
        {children}
      </div>
    </div>
  );
}

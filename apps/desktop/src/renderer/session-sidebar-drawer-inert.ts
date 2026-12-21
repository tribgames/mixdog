import { type RefObject, useLayoutEffect } from 'react';
import { DRAWER_COMMITTED_EVENT, DRAWER_INTENT_ATTRIBUTE, DRAWER_LIVE_ATTRIBUTE } from './drawer-intent';

/** The drawer's commit runs no slide: an instant commit, for which
 *  07-mobile-chrome.css drops the frame's transition unless a tap's intent
 *  stamp is still up. Callers check this before `getAnimations()`, which would
 *  only flush the style of everything the commit mounted (Settings opening
 *  over the drawer paid its whole recalc there). Attribute reads only. */
export function drawerCommitIsInstant(frame: Element): boolean {
  return (
    frame.getAttribute('data-motion') === 'instant' &&
    !frame.ownerDocument.documentElement.hasAttribute(DRAWER_INTENT_ATTRIBUTE)
  );
}

/** On the frame from the moment a close begins until an open begins: its
 *  outline layer then covers the content (07-mobile-chrome.css). */
const SHUT_ATTRIBUTE = 'data-drawer-shut';
/** The drawer's own content. The diff column keeps the inert its render gives it. */
const CONTENT_SELECTOR = ':scope > :is(.remote-pc-card, .activity-rail, .workbench-side-panel)';

/** Whether the drawer's content takes the finger and focus: from the first
 *  frame of an open (a drag under the finger, a tap's stamp, the commit) until
 *  a close begins (its stamp, a release toward closed, the commit). */
function drawerReachable(frame: Element, open: boolean): boolean {
  const live = frame.getAttribute(DRAWER_LIVE_ATTRIBUTE);
  if (live === 'drag') return true;
  const stamp = frame.ownerDocument.documentElement.getAttribute(DRAWER_INTENT_ATTRIBUTE);
  if (stamp !== null) return stamp === 'open';
  if (live !== null) return live === 'open';
  return open;
}

function setContentInert(frame: Element, inert: boolean): void {
  for (const element of frame.querySelectorAll(CONTENT_SELECTOR)) {
    if (element.hasAttribute('inert') !== inert) element.toggleAttribute('inert', inert);
  }
}

/** Phone drawer: nothing in it takes a tap, a scroll or focus from the moment
 *  a close begins until an open begins, and everything does from the open's
 *  first frame.
 *  - Open: `inert` goes synchronously, before the frame that first shows the
 *    content. A settled closed panel is display:none then, so dropping it costs
 *    no restyle.
 *  - Close: the frame's shield takes taps and scrolls at once, focus leaves,
 *    and `inert` lands two frames later. Flipping it on the shown sidebar costs
 *    as much as styling it afresh; two frames in, the slide already runs on the
 *    compositor, which that main-thread work does not stall.
 *  Desktop keeps `inert={!open}` in the render and this does nothing. */
export function usePhoneDrawerReach(
  ref: RefObject<HTMLElement | null>,
  open: boolean,
  phone: boolean,
  /** False while the panel is not rendered, so it is picked up when it is. */
  rendered = true
): void {
  // biome-ignore lint/correctness/useExhaustiveDependencies: rendered picks up the panel once it is rendered
  useLayoutEffect(() => {
    const panel = ref.current;
    const frame = panel?.closest<HTMLElement>('.sidebar-drawer-frame');
    if (!panel || !frame) return undefined;
    if (!phone) {
      if (frame.hasAttribute(SHUT_ATTRIBUTE)) {
        frame.removeAttribute(SHUT_ATTRIBUTE);
        setContentInert(frame, false);
        panel.toggleAttribute('inert', !open);
      }
      return undefined;
    }
    // A drag release commits while the gesture's inline end-state paint is
    // still on the sheet: say so, so a paint at rest is handed to the class
    // (touch-gestures.ts).
    if (frame.style.transform !== '') {
      frame.dispatchEvent(new Event(DRAWER_COMMITTED_EVENT, { bubbles: true }));
    }
    let pending = 0;
    const apply = (): void => {
      if (drawerReachable(frame, open)) {
        cancelAnimationFrame(pending);
        pending = 0;
        frame.removeAttribute(SHUT_ATTRIBUTE);
        setContentInert(frame, false);
        return;
      }
      if (!frame.hasAttribute(SHUT_ATTRIBUTE)) frame.setAttribute(SHUT_ATTRIBUTE, '');
      const focused = frame.ownerDocument.activeElement;
      if (focused instanceof HTMLElement && frame.contains(focused)) focused.blur();
      if (pending !== 0 || panel.hasAttribute('inert')) return;
      // A release's held open paint still pins the sheet: the slide starts when
      // it clears, which this observer sees.
      if (frame.getAttribute(DRAWER_LIVE_ATTRIBUTE) === 'open') return;
      pending = requestAnimationFrame(() => {
        pending = requestAnimationFrame(() => {
          pending = 0;
          setContentInert(frame, true);
        });
      });
    };
    apply();
    const observer = new MutationObserver(apply);
    observer.observe(frame, { attributeFilter: [DRAWER_LIVE_ATTRIBUTE] });
    observer.observe(frame.ownerDocument.documentElement, { attributeFilter: [DRAWER_INTENT_ATTRIBUTE] });
    return () => {
      observer.disconnect();
      cancelAnimationFrame(pending);
    };
  }, [ref, open, phone, rendered]);
}

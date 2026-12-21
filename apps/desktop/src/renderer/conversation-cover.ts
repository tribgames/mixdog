import { type RefObject, useLayoutEffect, useSyncExternalStore } from 'react';
import { DRAWER_LIVE_ATTRIBUTE } from './drawer-intent';
import { usePhoneSurfaceMarked } from './mobile-surface';
import { usePaneKey } from './pane-key-context';
import { parseColor } from './titlebar-dim';

/** On the root while an opaque layer hides the phone's whole conversation: the loops' pause rules read it
 *  (14-live-activity.css, 22-markdown.css). */
const COVERED_ATTRIBUTE = 'data-mixdog-conversation-covered';

const covers = new Set<symbol>();
const listeners = new Set<() => void>();

function publish(): void {
  document.documentElement.toggleAttribute(COVERED_ATTRIBUTE, covers.size > 0);
  for (const listener of [...listeners]) listener();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** On the root as a skin or a theme is painted (desktop-skin.ts, appearance/user-theme.ts). */
const LOOK_ATTRIBUTES = ['data-mixdog-skin', 'data-mixdog-skin-plate', 'data-mixdog-theme', 'data-mixdog-user-theme'];
/** The dock's form at its width: under a skin only the floating one is opaque (33-skin.css). */
const OVERLAY_ATTRIBUTE = 'data-overlay';

/** Whether nothing shows through `sheet` or beside it: its fill as the layout, the skin and the theme resolve it, over
 *  the whole visible screen (to the pixel its height is rounded to, shell-viewport.ts). */
function hidesScreen(sheet: HTMLElement, view: Window): boolean {
  if (parseColor(view.getComputedStyle(sheet).backgroundColor)?.a !== 1) return false;
  const box = sheet.getBoundingClientRect();
  const visual = view.visualViewport;
  const left = visual?.offsetLeft ?? 0;
  const top = visual?.offsetTop ?? 0;
  return (
    box.left <= left + 1 &&
    box.top <= top + 1 &&
    box.right >= left + (visual?.width ?? view.innerWidth) - 1 &&
    box.bottom >= top + (visual?.height ?? view.innerHeight) - 1
  );
}

/** `sheet`, a layer over the phone's conversation, covers it while it is at rest and hides all of it: from the end of its
 *  entrance (and of `backing`'s, the layer it fades in with) until the returned release, the first paint of a drag on it,
 *  or a turn of the phone, a skin or a theme that lets the conversation show. */
export function coverConversation(sheet: HTMLElement | null, backing?: HTMLElement | null): (() => void) | undefined {
  const view = sheet?.ownerDocument.defaultView as (Window & typeof globalThis) | null | undefined;
  if (!sheet || !view) return undefined;
  const cover = Symbol('cover');
  let frame = 0;
  let released = false;
  const uncover = () => {
    if (covers.delete(cover)) publish();
  };
  // Read in the coming frame, ahead of its paint: the commit that opens the sheet pays no style flush for it.
  const check = () => {
    cancelAnimationFrame(frame);
    frame = requestAnimationFrame(() => {
      if (sheet.hasAttribute(DRAWER_LIVE_ATTRIBUTE)) return;
      const moving = [sheet, backing]
        .flatMap((layer) => layer?.getAnimations() ?? [])
        .filter((animation) => animation.playState === 'running');
      if (moving.length > 0 || !hidesScreen(sheet, view)) uncover();
      else if (!covers.has(cover)) {
        covers.add(cover);
        publish();
      }
      if (moving.length === 0) return;
      void Promise.allSettled(moving.map((animation) => animation.finished)).then(() => {
        if (!released) check();
      });
    });
  };
  const changes = new view.MutationObserver(() => {
    uncover();
    check();
  });
  changes.observe(sheet, { attributeFilter: [DRAWER_LIVE_ATTRIBUTE, OVERLAY_ATTRIBUTE] });
  const looks = new view.MutationObserver(check);
  looks.observe(sheet.ownerDocument.documentElement, { attributeFilter: LOOK_ATTRIBUTES });
  const visual = view.visualViewport;
  view.addEventListener('resize', check);
  visual?.addEventListener('resize', check);
  visual?.addEventListener('scroll', check);
  check();
  return () => {
    released = true;
    cancelAnimationFrame(frame);
    changes.disconnect();
    looks.disconnect();
    view.removeEventListener('resize', check);
    visual?.removeEventListener('resize', check);
    visual?.removeEventListener('scroll', check);
    uncover();
  };
}

/** `coverConversation` for a layer while it is `open`, on the phone layout only: elsewhere no layer fills the window. */
export function useConversationCover(
  open: boolean,
  sheet: RefObject<HTMLElement | null>,
  backing?: RefObject<HTMLElement | null>
): void {
  const covering = usePhoneSurfaceMarked() && open;
  useLayoutEffect(
    () => (covering ? coverConversation(sheet.current, backing?.current) : undefined),
    [covering, sheet, backing]
  );
}

const unwatched = () => () => undefined;

/** Whether the pane conversation the caller sits in is covered; false in what the covering layers hold themselves.
 *  Only a caller that is watching re-renders as it changes. */
export function useConversationCovered(watch: boolean): boolean {
  const watching = usePaneKey() !== '' && watch;
  return useSyncExternalStore(
    watching ? subscribe : unwatched,
    () => watching && covers.size > 0,
    () => false
  );
}

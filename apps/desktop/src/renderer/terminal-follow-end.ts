import type { Terminal } from '@xterm/xterm';

/** Keeps a view that follows the output at its end when the browser, not the user, moves its scroll position: a taller pane or a shorter
 *  scroll area leaves less to scroll, and a new zoom counts anew. The browser tells of it a frame later; xterm takes that for the
 *  user's scrolling and holds the view where its end was. Called once `term` is open. */
export function followTerminalEnd(term: Terminal): void {
  const { element } = term;
  const area = element?.querySelector<HTMLElement>('.xterm-viewport');
  if (!element || !area) return;
  let position = area.scrollTop;
  let ratio = devicePixelRatio;
  /** Where the user has scrolled up to, until the `scroll` that tells of it; -1 otherwise. */
  let user = -1;

  // xterm scrolls within these events: a lower position after one is the user's doing, whatever else the frame brings.
  for (const type of ['wheel', 'touchmove']) {
    let before = 0;
    element.addEventListener(
      type,
      () => {
        before = area.scrollTop;
      },
      { capture: true, passive: true }
    );
    element.addEventListener(
      type,
      () => {
        if (area.scrollTop < before) user = area.scrollTop;
      },
      { passive: true }
    );
  }

  /** The browser's own answer: asked for more than there is, it stays only where nothing is left. */
  const standsAtEnd = (): boolean => {
    const at = area.scrollTop;
    area.scrollTop = area.scrollHeight;
    if (area.scrollTop === at) return true;
    area.scrollTop = at;
    return false;
  };
  let follows = false;
  // Around xterm's own listener on the same element, which moves the view.
  area.addEventListener(
    'scroll',
    () => {
      const { viewportY, baseY } = term.buffer.active;
      const at = area.scrollTop;
      const byUser = user >= at;
      user = -1;
      follows =
        viewportY >= baseY &&
        !byUser &&
        // A lower position at the very end: the end came up to it. Short of the end, a scrollbar or a key moved it.
        (at >= position || ratio !== devicePixelRatio || standsAtEnd());
      position = at;
      ratio = devicePixelRatio;
    },
    true
  );
  area.addEventListener('scroll', () => {
    if (follows) term.scrollToBottom();
  });
}

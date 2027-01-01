type Mover = ParentNode & { moveBefore?(node: Node, child: Node | null): void };

/** Puts `node` last in `target`. Between two places in the page its scroll positions, frames and focus stay as they are; a
 *  browser without `moveBefore` starts them over.
 *
 *  The frames go by themselves: Chromium 150 counts a frame once more on every element between it and the moved node at each
 *  move, and ends the process when an element's count passes 1,000 (fixed in Chromium's main branch). */
export function moveInPage(node: Element, target: Element): void {
  const place: Mover = target;
  if (!place.moveBefore || !node.isConnected || !target.isConnected) {
    target.appendChild(node);
    return;
  }
  const frames = [...node.querySelectorAll('iframe')].map((frame) => ({
    frame,
    parent: frame.parentNode as Mover,
    next: frame.nextSibling,
  }));
  for (const { frame } of frames) place.moveBefore(frame, null);
  place.moveBefore(node, null);
  // Last first: what follows a frame may be another one.
  for (const { frame, parent, next } of frames.reverse()) parent.moveBefore?.(frame, next);
}

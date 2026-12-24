// The script side of the drag feedback every surface shares (desktop/drag-feedback.css), beside the card of what is held
// (drag-lift.ts): whether a drop would change anything, and when a mark must go.

/** Whether `source` dropped on that side of `target` stands where it already stands; `ids` is what the list shows. */
export function dropKeepsPlace(
  ids: readonly string[],
  source: string,
  target: string,
  position: 'before' | 'after'
): boolean {
  const from = ids.indexOf(source);
  const to = ids.indexOf(target);
  return from >= 0 && (to === from || to === from + (position === 'before' ? 1 : -1));
}

/** Runs `left` whenever a native drag's pointer is no longer over the marked element. Followed at the window: an
 *  element's own dragleave goes missing when content scrolls under the pointer. Returns the unsubscribe. */
export function onDragOutside(marked: () => Element | null, left: () => void): () => void {
  const follow = (event: DragEvent) => {
    const pointed = event.type === 'dragleave' ? event.relatedTarget : event.target;
    if (marked() && !marked()?.contains(pointed as Node | null)) left();
  };
  window.addEventListener('dragover', follow, true);
  window.addEventListener('dragleave', follow, true);
  return () => {
    window.removeEventListener('dragover', follow, true);
    window.removeEventListener('dragleave', follow, true);
  };
}

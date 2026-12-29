const hasBox = (entries: ResizeObserverEntry[]): boolean => {
  const box = entries.at(-1)?.contentRect;
  return Boolean(box?.width && box.height);
};

/** Runs `run` once `element` has the box it is shown in: laid out with everything drawn along with it, before that is
 *  painted; not while it, or the window, is out of sight. Returns the end of the wait.
 *
 *  A page is given its address then, never before: a page of another site starts in its own process as soon as it is
 *  read, whatever the window is doing, and one that starts before the window laid its frame out finds a size of 0. */
export function onceSized(element: Element, run: () => void): () => void {
  const observer = new ResizeObserver((entries) => {
    if (!hasBox(entries)) return;
    observer.disconnect();
    run();
  });
  observer.observe(element);
  return () => observer.disconnect();
}

/** Tells whether `element` has a box, now and whenever it is given or loses one. Returns the end of it. */
export function watchBox(element: Element, tell: (boxed: boolean) => void): () => void {
  const observer = new ResizeObserver((entries) => tell(hasBox(entries)));
  observer.observe(element);
  return () => observer.disconnect();
}

/** Whether `frame` has not been given its page yet; the empty document it holds tells a load too. */
export function isBlankFrame(frame: Element): boolean {
  return !frame.hasAttribute('src') && !frame.hasAttribute('srcdoc');
}

// An explicit file link keeps its icon and caption on one line
// (22-markdown.css). Only one wider than its whole line is marked
// `data-overlong` and wraps instead of running past the column, so every link
// that fits lays out as an unbroken inline run. One observer watches the text
// blocks that hold such links. A link in a table cell is never marked: its
// width is the column's floor, and a table too wide for its frame scrolls.

const BLOCK = 'p, li, h1, h2, h3, h4, h5, h6, blockquote, dd, dt, th, td';
const linksByBlock = new Map<Element, Set<HTMLElement>>();
let observer: ResizeObserver | null = null;

function fitLinks(entries: readonly ResizeObserverEntry[]): void {
  for (const { target, contentRect } of entries) {
    for (const link of linksByBlock.get(target) ?? []) {
      // Wrapped or not, the caption's line fragments add up to its one-line width.
      let width = 0;
      for (const rect of link.getClientRects()) width += rect.width;
      link.toggleAttribute('data-overlong', width > contentRect.width + 0.5);
    }
  }
}

/** Starts fitting `link` to its line; the returned function stops it. */
export function observeFileLinkFit(link: HTMLElement): () => void {
  const block = link.parentElement?.closest(BLOCK) ?? link.parentElement;
  if (!block || block.matches('th, td')) return () => {};
  observer ??= new ResizeObserver(fitLinks);
  let links = linksByBlock.get(block);
  if (!links) {
    links = new Set();
    linksByBlock.set(block, links);
  }
  links.add(link);
  // A block already observed for another link is not delivered again by
  // observe alone; a fresh observation is, and it measures the new link.
  observer.unobserve(block);
  observer.observe(block);
  const held = links;
  return () => {
    held.delete(link);
    if (held.size > 0) return;
    linksByBlock.delete(block);
    observer?.unobserve(block);
  };
}

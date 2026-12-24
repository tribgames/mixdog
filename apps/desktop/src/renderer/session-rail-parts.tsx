// The session panel's building block: a category as a section of the panel: a
// head that folds it (the category's name with the fold's chevron beside it,
// then what it holds at the head's end), a body and a foot of actions in the
// island panels' grammar. Its head drags the section to another place in the
// panel.
import { ChevronDown, ChevronRight } from 'lucide-react';
import { type DragEvent, type KeyboardEvent, type ReactNode, useRef } from 'react';
import { type PaneSlice, usePaneSlice } from './desktop-snapshot-store';
import type { Snapshot } from './desktop-types';
import { dropKeepsPlace, onDragOutside } from './drag-feedback';
import { liftNativeDrag } from './drag-lift';
import { useScrollProgress } from './scroll-progress';
import { moveSessionRailCategory, releasePointerFocus, type SessionRailCategory } from './session-rail-folds';
import { useSurfaceActive } from './surface-activity';

/** The category whose head is being dragged; drops are taken from it alone. */
let dragged: SessionRailCategory | null = null;
/** The section that shows where a drop would put it. */
let marked: HTMLElement | null = null;

function markDrop(section: HTMLElement | null, position: 'before' | 'after' = 'before'): void {
  marked?.removeAttribute('data-drop-position');
  marked = section;
  section?.setAttribute('data-drop-position', position);
}

/** The categories the panel around `node` shows, in order. */
function shownCategories(node: Element): SessionRailCategory[] {
  const sections = node
    .closest('.session-rail-content')
    ?.querySelectorAll<HTMLElement>('.session-rail-sec[data-category]:not([data-leaving])');
  return [...(sections ?? [])].map((section) => section.dataset.category as SessionRailCategory);
}

/** A section's own part of the lane. The panel's surface is heard too: covered, the panel hears no lane, and the commit
 *  that shows it again draws the lane's present state. */
export function useRailSlice(sessionId: string, slice: PaneSlice): Snapshot {
  useSurfaceActive();
  return usePaneSlice(sessionId, slice);
}

export function RailSection({
  category,
  title,
  count,
  summary,
  meta,
  action,
  open,
  onToggle,
  foot,
  scroll = false,
  children,
}: {
  /** The session category it holds; a section without one stays where it is drawn. */
  category?: SessionRailCategory;
  title: string;
  /** The figure at the head's end (a state mark, then how many or how far). */
  count?: ReactNode;
  /** What the category holds, shown at the head's end while it is closed. */
  summary?: ReactNode;
  /** The head's end in both states; replaces the summary. */
  meta?: ReactNode;
  /** Controls at the head's end, separate from the fold button. */
  action?: ReactNode;
  open: boolean;
  onToggle(): void;
  /** The foot's own buttons or line. */
  foot?: ReactNode;
  /** The body is a list that scrolls inside the section past its height. */
  scroll?: boolean;
  children: ReactNode;
}) {
  const Chevron = open ? ChevronDown : ChevronRight;
  const end = meta ?? (open ? null : summary);
  // A scrolling list's position, for its edge fades (session-rail.css); the list is drawn anew each time it opens.
  const list = useRef<HTMLDivElement>(null);
  useScrollProgress(list, undefined, open && scroll);
  const onKeyDown = (event: KeyboardEvent<HTMLButtonElement>) => {
    if (!category || !event.altKey || (event.key !== 'ArrowUp' && event.key !== 'ArrowDown')) return;
    const head = event.currentTarget;
    const shown = shownCategories(head);
    const down = event.key === 'ArrowDown';
    const neighbour = shown[shown.indexOf(category) + (down ? 1 : -1)];
    if (!neighbour) return;
    event.preventDefault();
    moveSessionRailCategory(category, neighbour, down);
    // The section moved in the document, which drops focus: the head keeps it.
    requestAnimationFrame(() => head.focus());
  };
  const onDragOver = (event: DragEvent<HTMLElement>) => {
    if (!category || !dragged) return;
    const section = event.currentTarget;
    const box = section.getBoundingClientRect();
    const position = event.clientY > box.top + box.height / 2 ? 'after' : 'before';
    if (dropKeepsPlace(shownCategories(section), dragged, category, position)) {
      markDrop(null);
      return;
    }
    event.preventDefault();
    event.dataTransfer.dropEffect = 'move';
    markDrop(section, position);
  };
  const onDrop = (event: DragEvent<HTMLElement>) => {
    if (!category || !dragged || marked !== event.currentTarget) return;
    event.preventDefault();
    moveSessionRailCategory(dragged, category, marked.dataset.dropPosition === 'after');
    markDrop(null);
  };
  return (
    <section
      className="session-rail-sec"
      data-category={category}
      data-open={open || undefined}
      aria-label={title}
      data-drop-line={category ? 'row' : undefined}
      onDragOver={onDragOver}
      onDrop={onDrop}
    >
      <div className="session-rail-hd">
        <button
          type="button"
          className="session-rail-tg"
          aria-expanded={open}
          aria-keyshortcuts={category ? 'Alt+ArrowUp Alt+ArrowDown' : undefined}
          draggable={Boolean(category)}
          data-drag-handle={category ? '' : undefined}
          onClick={(event) => {
            onToggle();
            releasePointerFocus(event);
          }}
          onKeyDown={onKeyDown}
          onDragStart={(event) => {
            if (!category) return;
            const head = event.currentTarget;
            const section = head.closest<HTMLElement>('.session-rail-sec');
            dragged = category;
            event.dataTransfer.effectAllowed = 'move';
            event.dataTransfer.setData('text/plain', title);
            liftNativeDrag(event.nativeEvent, section ?? head);
            section?.setAttribute('data-reordering', 'true');
            const unfollow = onDragOutside(
              () => marked,
              () => markDrop(null)
            );
            // On the head itself: a section taken out of the panel mid-drag still gets its dragend, unseen by React.
            const onEnd = () => {
              dragged = null;
              markDrop(null);
              unfollow();
              section?.removeAttribute('data-reordering');
            };
            head.addEventListener('dragend', onEnd, { once: true });
          }}
        >
          <span className="session-rail-tt">{title}</span>
          <Chevron size={12} className="session-rail-cv" aria-hidden="true" />
          <span className="session-rail-sm">{end}</span>
          {count != null && <span className="session-rail-ct">{count}</span>}
        </button>
        {action}
      </div>
      {open && (
        <div ref={scroll ? list : undefined} className="session-rail-bd" data-scroll={scroll || undefined}>
          {children}
        </div>
      )}
      {open && foot && <div className="session-rail-ft">{foot}</div>}
    </section>
  );
}

/** A fold inside a category (a to-do group): its name, the chevron, then how
 *  many it holds, in the order of the category's own head. */
export function RailFold({
  id,
  name,
  count,
  open,
  onToggle,
}: {
  id: string;
  name: ReactNode;
  count?: number;
  open: boolean;
  onToggle(): void;
}) {
  return (
    <button
      type="button"
      className="session-rail-gh"
      data-fold={id}
      aria-expanded={open}
      onClick={(event) => {
        onToggle();
        releasePointerFocus(event);
      }}
    >
      <span className="session-rail-gn">{name}</span>
      {open ? (
        <ChevronDown size={12} className="session-rail-cv" aria-hidden="true" />
      ) : (
        <ChevronRight size={12} className="session-rail-cv" aria-hidden="true" />
      )}
      {count != null && <span className="session-rail-ct">{count}</span>}
    </button>
  );
}

/** A row that opens a picker: arrow keys open it too, as on the composer's pill. */
export function openOnArrow(event: KeyboardEvent<HTMLElement>, open: boolean, show: () => void): void {
  if (open || (event.key !== 'ArrowDown' && event.key !== 'ArrowUp')) return;
  event.preventDefault();
  show();
}

/** The "▾" a pressable Info row shows on hover, focus or while its picker is open. */
export function RailPickMark() {
  return <ChevronDown size={12} className="session-rail-pk" aria-hidden="true" />;
}

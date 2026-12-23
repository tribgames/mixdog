// The session panel's building block: a category as a section of the panel: a
// head that folds it (the category's name with the fold's chevron beside it,
// then what it holds at the head's end), a body and a foot of actions in the
// island panels' grammar. Its head drags the section to another place in the
// panel.
import { ChevronDown, ChevronRight } from 'lucide-react';
import { type DragEvent, type KeyboardEvent, type ReactNode, useRef } from 'react';
import { type PaneSlice, usePaneSlice } from './desktop-snapshot-store';
import type { Snapshot } from './desktop-types';
import { useScrollProgress } from './scroll-progress';
import {
  moveSessionRailCategory,
  releasePointerFocus,
  type SessionRailCategory,
  sessionRailOrderNow,
  setSessionRailOrder,
} from './session-rail-folds';
import { useSurfaceActive } from './surface-activity';

/** The category whose head is being dragged (drops are taken from it alone),
 *  and the arrangement it was picked up from. */
let dragged: { category: SessionRailCategory; from: readonly SessionRailCategory[] } | null = null;

/** A category is being dragged to another place. */
export function sessionRailDragging(): boolean {
  return dragged !== null;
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
    const sections = head
      .closest('.session-rail-content')
      ?.querySelectorAll<HTMLElement>('.session-rail-sec:not([data-leaving])');
    const shown = [...(sections ?? [])].map((node) => node.dataset.category as SessionRailCategory);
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
    event.preventDefault();
    event.dataTransfer.dropEffect = 'move';
    if (dragged.category === category) return;
    const box = event.currentTarget.getBoundingClientRect();
    moveSessionRailCategory(dragged.category, category, event.clientY > box.top + box.height / 2);
  };
  return (
    <section
      className="session-rail-sec"
      data-category={category}
      data-open={open || undefined}
      aria-label={title}
      onDragOver={onDragOver}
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
            dragged = { category, from: sessionRailOrderNow() };
            event.dataTransfer.effectAllowed = 'move';
            event.dataTransfer.setData('text/plain', title);
            // What is carried is the whole section, held where it was pressed.
            const section = event.currentTarget.closest<HTMLElement>('.session-rail-sec');
            if (!section) return;
            const box = section.getBoundingClientRect();
            event.dataTransfer.setDragImage(section, event.clientX - box.left, event.clientY - box.top);
            // After the browser has taken the section's picture: its place in the column dims.
            requestAnimationFrame(() => {
              if (dragged) section.setAttribute('data-reordering', 'true');
            });
          }}
          onDragEnd={(event) => {
            // Let go outside the panel or cancelled with Escape: the order it was picked up from.
            if (dragged && event.dataTransfer.dropEffect === 'none') setSessionRailOrder(dragged.from);
            dragged = null;
            event.currentTarget.closest<HTMLElement>('.session-rail-sec')?.removeAttribute('data-reordering');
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

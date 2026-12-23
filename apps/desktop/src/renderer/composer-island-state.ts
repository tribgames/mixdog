import { createContext, createElement, type Dispatch, type SetStateAction, useContext, useState } from 'react';

/** The island's expandable tabs. Only one is open at a time; the files
 *  segment opens the pane's side dock instead, and is a tab only where the
 *  surface has no dock. */
export type ComposerIslandTab =
  | ''
  | 'goal'
  | 'agents'
  | 'shells'
  | 'files'
  | 'files-menu'
  | 'branch'
  | 'git'
  | 'resume';

/** What the island draws: its pill of segments, the open tab, or a card or notice in the place of both. */
export type ComposerIslandMode = 'pill' | 'panel' | 'approval' | 'flash';

export const ComposerIslandContext = createContext<{
  expanded: ComposerIslandTab;
  mode: ComposerIslandMode;
  setExpanded: Dispatch<SetStateAction<ComposerIslandTab>>;
  /** The pill advance (width plus separator margin) a late-reading segment
   *  last had, one per form of the fit; empty when none is known. */
  reserveOf(kind: IslandReservedSegment): readonly number[];
} | null>(null);

/** Segments whose presence waits on a read (the session's branch menu, its
 *  changes, the repository status) after the island mounts. */
export type IslandReservedSegment = 'branch' | 'files' | 'git';
export type IslandSegmentReserves = Record<IslandReservedSegment, readonly number[]>;

/** The segment's room while it reads: the fit sizes it to the segment's width
 *  in each form (data-reserve-widths, useIslandFit); the full form's until then. */
export function IslandSegmentPending({
  kind,
  holdEntry = false,
}: {
  kind: IslandReservedSegment;
  holdEntry?: boolean;
}) {
  const island = useContext(ComposerIslandContext);
  const [widths] = useState(() => island?.reserveOf(kind) ?? []);
  const marks = { 'data-island-pending': kind, ...(holdEntry ? { 'data-entry-pending': '' } : {}) };
  if (!widths.some((width) => width > 0)) return createElement('span', { hidden: true, ...marks });
  return createElement('span', {
    className: 'composer-island-reserve',
    'aria-hidden': true,
    'data-reserve-widths': widths.join(' '),
    ...marks,
    style: { width: `${widths[0]}px` },
  });
}

/** The composer region the overlay bot stands in (the focused pane's) and the
 *  width (CSS px) it takes at the card's right end; 0 when none. */
let petReserve: { region: Element | null; width: number } = { region: null, width: 0 };
const petReserveListeners = new Set<() => void>();

/** Set by the overlay's publisher (desktop-pet-publisher.tsx) from main's
 *  app layout; listeners hear only a change. */
export function setPetIslandReserve(region: Element | null, width: number): void {
  const next = width > 0 && region ? { region, width } : { region: null, width: 0 };
  if (next.region === petReserve.region && next.width === petReserve.width) return;
  petReserve = next;
  for (const listener of [...petReserveListeners]) listener();
}

/** The width the bot takes beside `island`: only the island in the bot's
 *  composer region gives way to it. */
export function petIslandReserveFor(island: Element): number {
  return petReserve.region?.contains(island) ? petReserve.width : 0;
}

export function subscribePetIslandReserve(listener: () => void): () => void {
  petReserveListeners.add(listener);
  return () => petReserveListeners.delete(listener);
}

/** Whether a segment's button and its open tab are drawn: an approval or a notice hides both, any open tab the button. */
export function useIslandSegmentShown(open: boolean): { button: boolean; tab: boolean } {
  const mode = useContext(ComposerIslandContext)?.mode ?? (open ? 'panel' : 'pill');
  return { button: mode === 'pill', tab: open && mode === 'panel' };
}

/** Open state of one island tab. Inside the composer island the island owns
 *  it (one open tab at a time); a segment rendered on its own keeps it local. */
export function useComposerIslandTab(tab: Exclude<ComposerIslandTab, ''>): [boolean, (open: boolean) => void] {
  const island = useContext(ComposerIslandContext);
  const [localOpen, setLocalOpen] = useState(false);
  if (!island) return [localOpen, setLocalOpen];
  return [
    island.expanded === tab,
    (open) => {
      if (open) island.setExpanded(tab);
      // Against the current tab, not this render's: a close that lands after
      // another tab opened (an unmounting segment) leaves that tab open.
      else island.setExpanded((current) => (current === tab ? '' : current));
    },
  ];
}

// The viewer's strip draws the thumbs near its viewport, with one empty box of their width on either side: a strip of every
// loaded work is thousands of lazy pictures, and Chromium computes where each of them stands at every frame, also in a
// Studio left behind another tab.
import { type CSSProperties, type RefObject, useCallback, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { flushSync } from 'react-dom';

import { useStudioScrollFollower } from './studio-pane-geometry';
import type { MediaAsset } from './studio-support';

/** `.studio-detail-film`'s own gaps and a run's frame (19-studio.css); a thumb's width is the strip's custom property. */
const GAP = 6;
const RUN_GAP = 4;
const RUN_FRAME = 6;

/** The runs drawn on each side of the open work's while the strip has no box (hidden, or not laid out yet). */
const UNMEASURED_RUNS = 20;

interface FilmWindow {
  first: number;
  last: number;
}

/** The runs in reach of where the strip stood with `shownId` open. */
interface HeldWindow extends FilmWindow {
  shownId: string;
  /** Found from the strip's own box: a stand-in for it gives way at the first measure. */
  measured: boolean;
}

/** Where a run starts in the strip: that many thumbs and pixels from its beginning. */
interface FilmPlace {
  thumbs: number;
  pixels: number;
}

function filmPlaces(runs: readonly (readonly MediaAsset[])[]): FilmPlace[] {
  const places = [{ thumbs: 0, pixels: 0 }];
  for (const run of runs) {
    const from = places[places.length - 1];
    places.push({
      thumbs: from.thumbs + run.length,
      pixels: from.pixels + GAP + (run.length > 1 ? RUN_GAP * (run.length - 1) + RUN_FRAME : 0),
    });
  }
  return places;
}

/** The room of the runs from `from` up to `to`, without the gap that follows an item of its own; null for none. */
function roomStyle(from: FilmPlace, to: FilmPlace): CSSProperties | null {
  const thumbs = to.thumbs - from.thumbs;
  if (!thumbs) return null;
  return {
    flex: 'none',
    width: `calc(${thumbs} * var(--studio-film-thumb) + ${to.pixels - from.pixels - GAP}px)`,
  };
}

/** The runs the strip draws and the room of the rest. The strip centres the run of `shownId` when another work opens. */
export function useStudioFilmWindow(
  strip: RefObject<HTMLElement | null>,
  runs: readonly (readonly MediaAsset[])[],
  shownId: string
): FilmWindow & { before: CSSProperties | null; after: CSSProperties | null } {
  const places = useMemo(() => filmPlaces(runs), [runs]);
  const [held, setHeld] = useState<HeldWindow | null>(null);
  const shownRun = Math.max(
    0,
    runs.findIndex((run) => run.some((entry) => entry.id === shownId))
  );
  const centredId = useRef('');
  const place = useCallback(() => {
    const node = strip.current;
    if (!node) return;
    const width = node.clientWidth;
    const thumb = node.querySelector<HTMLElement>('.studio-detail-film-thumb')?.offsetWidth ?? 0;
    if (!width || !thumb) {
      const first = Math.max(0, shownRun - UNMEASURED_RUNS);
      setHeld((current) =>
        current?.measured && current.shownId === shownId
          ? current
          : { first, last: shownRun + UNMEASURED_RUNS, shownId, measured: false }
      );
      return;
    }
    const shown = centredId.current === shownId ? null : node.querySelector<HTMLElement>('[aria-current="true"]');
    if (shown) {
      centredId.current = shownId;
      // Only the strip scrolls, never the page around it.
      node.scrollLeft = Math.max(0, shown.offsetLeft - (width - shown.offsetWidth) / 2);
    }
    const starts = places.slice(0, -1).map(({ thumbs, pixels }) => thumbs * thumb + pixels);
    const within = (margin: number): FilmWindow => {
      const first = starts.findLastIndex((start) => start <= node.scrollLeft - margin);
      const last = starts.findLastIndex((start) => start < node.scrollLeft + width + margin);
      return { first: Math.max(0, first), last };
    };
    const needed = within(width / 2);
    setHeld((current) => {
      const stands = current?.measured && current.shownId === shownId;
      if (stands && current.first <= needed.first && current.last >= needed.last) return current;
      return { ...within(width), shownId, measured: true };
    });
  }, [places, shownId, shownRun, strip]);
  // A work just opened may stand where nothing is drawn yet: its run alone is drawn until the strip stands at it.
  const stands = held !== null && (held.shownId === shownId || (shownRun >= held.first && shownRun <= held.last));
  const first = Math.min(stands ? held.first : shownRun, runs.length - 1);
  const last = Math.min(stands ? held.last : shownRun, runs.length - 1);
  useLayoutEffect(place, [place]);
  const follow = useCallback(() => {
    const node = strip.current;
    if (!node) return;
    const focused = node.contains(document.activeElement);
    flushSync(place);
    // A thumb gone with the focus leaves it to the viewer, whose Tab and keys go on.
    if (focused && !node.contains(document.activeElement)) {
      node.closest<HTMLElement>('[role="dialog"]')?.focus({ preventScroll: true });
    }
  }, [place, strip]);
  useStudioScrollFollower(strip, follow);
  const end = places[runs.length];
  return {
    first,
    last,
    before: roomStyle(places[0], places[first]),
    after: roomStyle(places[last + 1] ?? end, end),
  };
}

// Where the activity rail's items stand and where a held one lands: the rules alone, no DOM and no storage.
import type { ActivityRailItemId, ActivityRailLayout } from '../shared/activity-rail-layout';

/** Height of one rail cell (06-activity-rail.css). */
export const RAIL_CELL = 44;

export type RailSection = 'upper' | 'lower';
/** `index` counts the items on the rail in that section. */
export interface RailPlace {
  section: RailSection;
  index: number;
}
/** The items on the rail, top to bottom. */
export type RailItems = Record<RailSection, ActivityRailItemId[]>;

export const isRailItem = (layout: ActivityRailLayout, id: string): id is ActivityRailItemId =>
  [...layout.upper, ...layout.lower].some((item) => item === id);

/** What this surface offers and the user has not hidden. */
export function railItems(layout: ActivityRailLayout, offered: ReadonlySet<string>): RailItems {
  const on = (id: ActivityRailItemId) => offered.has(id) && !layout.hidden.includes(id);
  return { upper: layout.upper.filter(on), lower: layout.lower.filter(on) };
}

export function railPlaceOf(items: RailItems, id: string): RailPlace | null {
  for (const section of ['upper', 'lower'] as const) {
    const index = (items[section] as readonly string[]).indexOf(id);
    if (index >= 0) return { section, index };
  }
  return null;
}

export const samePlace = (a: RailPlace | null, b: RailPlace | null): boolean =>
  a === b || (a !== null && b !== null && a.section === b.section && a.index === b.index);

export const railItemsWithout = (items: RailItems, id: string): RailItems => ({
  upper: items.upper.filter((item) => item !== id),
  lower: items.lower.filter((item) => item !== id),
});

/** `id` put on the rail at `place`. Items that are not on the rail stay beside the neighbour they have. */
export function moveRailItem(
  layout: ActivityRailLayout,
  items: RailItems,
  id: ActivityRailItemId,
  { section, index }: RailPlace
): ActivityRailLayout {
  const others = railItemsWithout(items, id)[section];
  const from = railPlaceOf(items, id);
  const next = { ...railItemsWithout(layout, id), hidden: layout.hidden.filter((item) => item !== id) };
  const list = next[section];
  const after = others[index - 1];
  const before = others[index];
  const rises = from?.section === section && index < from.index;
  let at = list.length;
  if (before && (rises || !after)) at = list.indexOf(before);
  else if (after) at = list.indexOf(after) + 1;
  list.splice(at, 0, id);
  return next;
}

export function hideRailItem(layout: ActivityRailLayout, id: ActivityRailItemId): ActivityRailLayout {
  return { ...layout, hidden: [...layout.hidden, id] };
}

/** Back at the place it kept. The same layout for one that is not hidden. */
export function showRailItem(layout: ActivityRailLayout, id: ActivityRailItemId): ActivityRailLayout {
  if (!layout.hidden.includes(id)) return layout;
  return { ...layout, hidden: layout.hidden.filter((item) => item !== id) };
}

/** One step up or down, over the border between the sections too; null at the rail's end. A hidden item comes in at the
 *  border. */
export function railStep(items: RailItems, id: string, down: boolean): RailPlace | null {
  const place = railPlaceOf(items, id);
  const border: RailPlace = down
    ? { section: 'lower', index: 0 }
    : { section: 'upper', index: railItemsWithout(items, id).upper.length };
  if (!place) return border;
  const index = place.index + (down ? 1 : -1);
  if (index >= 0 && index < items[place.section].length) return { section: place.section, index };
  return place.section === border.section ? null : border;
}

const sum = (values: number[]) => values.reduce((total, value) => total + value, 0);

/** The place whose edge is nearest. */
const nearest = (value: number, edges: number[]) =>
  edges.reduce((best, edge, index) => (Math.abs(edge - value) < Math.abs(edges[best] - value) ? index : best), 0);

/** Past this much of More's cell a held item is over it; the rest of the cell belongs to the sections. */
const MORE_EDGE = 8;

/** Which place, or More, a held item is at. All positions are of the page. */
export function aimAtRail({
  rest,
  gap,
  gapHeight,
  heightOf,
  upperTop,
  lowerTop,
  lowerEnd,
  card,
  y,
}: {
  /** The items on the rail without the held one. */
  rest: RailItems;
  /** Where its gap stands now. */
  gap: RailPlace | null;
  gapHeight: number;
  heightOf(id: ActivityRailItemId): number;
  /** The first upper cell's top, wherever it is scrolled. */
  upperTop: number;
  /** Where the lower section begins to cover a scrolled upper one. */
  lowerTop: number;
  /** The last lower item's bottom. */
  lowerEnd: number;
  card: { top: number; height: number };
  y: number;
}): RailPlace | 'more' {
  const half = RAIL_CELL / 2;
  const bottom = card.top + card.height;
  // Of a card taller than a cell, the cell the pointer holds.
  const probe = Math.max(card.top + half, Math.min(y, bottom - half));
  const more = upperTop + sum(rest.upper.map(heightOf)) + (gap?.section === 'upper' ? gapHeight : 0);
  if (probe >= lowerTop || probe > more + RAIL_CELL - MORE_EDGE) {
    const places = Array.from({ length: rest.lower.length + 1 }, (_, at) => at);
    const edges = places.map((at) => lowerEnd - sum(rest.lower.slice(at).map(heightOf)));
    return { section: 'lower', index: nearest(bottom, edges) };
  }
  if (probe >= more + MORE_EDGE) return 'more';
  const places = Array.from({ length: rest.upper.length + 1 }, (_, at) => at);
  const edges = places.map((at) => upperTop + sum(rest.upper.slice(0, at).map(heightOf)));
  return { section: 'upper', index: nearest(card.top, edges) };
}

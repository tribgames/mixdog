/** Where a press and the keys put an element: every place the pointer can drop it, one after another. */
import {
  capsulesWithout,
  type ComposerLayout,
  type DropTarget,
  hidingOrder,
  moveInHiding,
  moveItem,
  type Place,
  placeOf,
  PLACES,
  separatorKind,
  type Zone,
  zoneOf,
  ZONES,
} from '../composer-layout';

const ZONE_IDS = Object.keys(ZONES) as Zone[];

/** What only parts others has no capsule of its own. */
export const standsAlone = (id: string) => separatorKind(id) === null;

/** The last spot of a place; null where a separator would have nothing to part. */
function endOf(layout: ComposerLayout, place: Place, id: string): DropTarget | null {
  const capsules = capsulesWithout(layout, place, id);
  const last = capsules.at(-1);
  if (last) return { place, capsule: capsules.length - 1, index: last.length };
  return standsAlone(id) ? { place, beside: 0 } : null;
}

function targetsIn(layout: ComposerLayout, zone: Zone, id: string): DropTarget[] {
  const alone = standsAlone(id);
  return ZONES[zone].flatMap((place): DropTarget[] => {
    const capsules = capsulesWithout(layout, place, id);
    const beside = (at: number) => (alone && (zone === 'island' || !capsules.length) ? [{ place, beside: at }] : []);
    return [
      ...beside(0),
      ...capsules.flatMap((capsule, at) => [
        ...Array.from({ length: capsule.length + 1 }, (_, index) => ({ place, capsule: at, index })),
        ...beside(at + 1),
      ]),
    ];
  });
}

const onRight = (place: Place) => /-(right|end)$/.test(place);

/** The end of the first place of a zone that can take it: the island's middle, then the side it is from, then the
 *  other one. */
function endWithin(layout: ComposerLayout, zone: Zone, id: string, right: boolean): DropTarget | null {
  const turn = (place: Place) => (place === 'island-mid' ? 0 : onRight(place) === right ? 1 : 2);
  const places = [...ZONES[zone]].sort((a, b) => turn(a) - turn(b));
  return places.map((place) => endOf(layout, place, id)).find((target) => target !== null) ?? null;
}

/** Where a press in the tray adds it; null where a separator would have nothing to part anywhere. */
export function firstEnd(layout: ComposerLayout, id: string): DropTarget | null {
  return ZONE_IDS.map((zone) => endWithin(layout, zone, id, false)).find((target) => target !== null) ?? null;
}

type Filter = (id: string) => boolean;

/** How what shows of a layout reads: which of several lines or dots stands where makes no difference. */
const reading = (layout: ComposerLayout, isShown: Filter) =>
  JSON.stringify(
    PLACES.map((place) =>
      layout.places[place]
        .map((capsule) => capsule.flatMap((id) => separatorKind(id) ?? (isShown(id) ? id : [])))
        .filter((capsule) => capsule.length > 0)
    )
  );

/** One spot further within the zone, past what does not show; the same layout at its end. */
export function stepWithin(layout: ComposerLayout, id: string, by: -1 | 1, isShown: Filter): ComposerLayout {
  const place = placeOf(layout, id);
  if (!place) return layout;
  const now = reading(layout, isShown);
  const ways = targetsIn(layout, zoneOf(place), id).map((target) => moveItem(layout, id, target));
  const from = ways.findIndex((way) => reading(way, isShown) === now);
  for (let at = from + by; ways[at]; at += by) if (reading(ways[at], isShown) !== now) return ways[at];
  return layout;
}

/** The next zone up or down that can take it, on the same side if that can; below the last one it is out. */
export function stepAcross(layout: ComposerLayout, id: string, by: -1 | 1): ComposerLayout {
  const from = placeOf(layout, id);
  if (!from && by > 0) return layout;
  const right = from !== null && onRight(from);
  let at = (from ? ZONE_IDS.indexOf(zoneOf(from)) : ZONE_IDS.length) + by;
  for (; at >= 0 && at < ZONE_IDS.length; at += by) {
    const target = endWithin(layout, ZONE_IDS[at], id, right);
    if (target) return moveItem(layout, id, target);
  }
  return at < 0 ? layout : moveItem(layout, id, null);
}

/** Another turn in a zone's order of hiding: `index` counts in what the page lists of it without the element. */
export function giveTurn(
  layout: ComposerLayout,
  zone: Zone,
  id: string,
  index: number,
  isListed: Filter
): ComposerLayout {
  const others = hidingOrder(layout, zone).filter((other) => other !== id);
  const listed = others.filter(isListed);
  if (!listed.length) return layout;
  const at = index > 0 ? others.indexOf(listed[index - 1]) + 1 : others.indexOf(listed[0]);
  return moveInHiding(layout, zone, id, at);
}

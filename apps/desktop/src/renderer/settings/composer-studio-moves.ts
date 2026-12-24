/** Where a press and the keys put an element: every place the pointer can drop it, one after another. */
import {
  capsulesWithout,
  type ComposerLayout,
  type DropTarget,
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
export function endOf(layout: ComposerLayout, place: Place, id: string): DropTarget | null {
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

/** How a layout reads: which of several lines or dots stands where makes no difference. */
const reading = (layout: ComposerLayout) =>
  JSON.stringify(PLACES.map((place) => layout.places[place].map((all) => all.map((id) => separatorKind(id) ?? id))));

/** One spot further within the zone; the same layout at its end. */
export function stepWithin(layout: ComposerLayout, id: string, by: -1 | 1): ComposerLayout {
  const place = placeOf(layout, id);
  if (!place) return layout;
  const now = reading(layout);
  const ways = targetsIn(layout, zoneOf(place), id).map((target) => moveItem(layout, id, target));
  const from = ways.findIndex((way) => reading(way) === now);
  for (let at = from + by; ways[at]; at += by) if (reading(ways[at]) !== now) return ways[at];
  return layout;
}

/** The next zone up or down, on the same side; below the last one an element is out. */
export function stepAcross(layout: ComposerLayout, id: string, by: -1 | 1): ComposerLayout {
  const from = placeOf(layout, id);
  if (!from && by > 0) return layout;
  const right = from !== null && /-(right|end)$/.test(from);
  let at = (from ? ZONE_IDS.indexOf(zoneOf(from)) : ZONE_IDS.length) + by;
  for (; at >= 0 && at < ZONE_IDS.length; at += by) {
    const zone = ZONE_IDS[at];
    const target = endOf(layout, zone === 'island' ? 'island-mid' : `${zone}-${right ? 'right' : 'left'}`, id);
    if (target) return moveItem(layout, id, target);
  }
  return at < 0 ? layout : moveItem(layout, id, null);
}

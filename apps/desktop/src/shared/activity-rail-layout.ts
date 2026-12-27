import {
  ACTIVITY_RAIL_PIN_IDS,
  DEFAULT_ACTIVITY_RAIL_PINS,
  storedPinsState,
  type ActivityRailPinsState,
} from './activity-rail-pins';

/** `desktop.activityRailPins` may only ever hold ACTIVITY_RAIL_PIN_IDS: a 1.5.9 client drops the whole list over one other id.
 *  An item added later belongs here alone. */
export const ACTIVITY_RAIL_ITEM_IDS = [...ACTIVITY_RAIL_PIN_IDS, 'usage', 'statistics', 'settings'] as const;
export type ActivityRailItemId = (typeof ACTIVITY_RAIL_ITEM_IDS)[number];

export interface ActivityRailLayout {
  /** `upper` and `lower` together hold every id once, hidden ones included: a hidden item keeps its place. */
  upper: ActivityRailItemId[];
  lower: ActivityRailItemId[];
  /** Never `settings`. */
  hidden: ActivityRailItemId[];
}

export interface ActivityRailState extends ActivityRailPinsState {
  /** As stored; absent while the host stores none. The pins decide over it (`reconcileActivityRailLayout`). */
  layout?: unknown;
}

type Section = 'upper' | 'lower';
const SECTIONS: readonly Section[] = ['upper', 'lower'];

export const DEFAULT_ACTIVITY_RAIL_LAYOUT: Readonly<ActivityRailLayout> = {
  upper: [...ACTIVITY_RAIL_PIN_IDS],
  lower: ['usage', 'statistics', 'settings'],
  hidden: ACTIVITY_RAIL_PIN_IDS.filter((id) => !DEFAULT_ACTIVITY_RAIL_PINS.includes(id)),
};

const isItem = (id: unknown): id is ActivityRailItemId => (ACTIVITY_RAIL_ITEM_IDS as readonly unknown[]).includes(id);
const isPin = (id: ActivityRailItemId): boolean => (ACTIVITY_RAIL_PIN_IDS as readonly string[]).includes(id);

/** A complete layout from any stored value: unknown and repeated ids are dropped, a missing one takes its default place and
 *  visibility. */
export function normalizeActivityRailLayout(value: unknown): ActivityRailLayout {
  const stored = value && typeof value === 'object' ? (value as Record<string, unknown>) : {};
  const items = (key: string): ActivityRailItemId[] => {
    const list = stored[key];
    return Array.isArray(list) ? list.filter(isItem) : [];
  };
  const placed = new Set<ActivityRailItemId>();
  const take = (id: ActivityRailItemId): boolean => !placed.has(id) && Boolean(placed.add(id));
  const sections = { upper: items('upper').filter(take), lower: items('lower').filter(take) };
  const hidden = new Set(items('hidden').filter((id) => placed.has(id)));
  for (const section of SECTIONS) {
    const list = sections[section];
    const order = DEFAULT_ACTIVITY_RAIL_LAYOUT[section];
    order.forEach((id, at) => {
      if (placed.has(id)) return;
      const before = order
        .slice(0, at)
        .reverse()
        .find((other) => list.includes(other));
      list.splice(before ? list.indexOf(before) + 1 : 0, 0, id);
      if (DEFAULT_ACTIVITY_RAIL_LAYOUT.hidden.includes(id)) hidden.add(id);
    });
  }
  hidden.delete('settings');
  return { ...sections, hidden: [...sections.upper, ...sections.lower].filter((id) => hidden.has(id)) };
}

/** The visible items `desktop.activityRailPins` tells, top to bottom. */
export function activityRailPinsOf(layout: ActivityRailLayout): ActivityRailItemId[] {
  return [...layout.upper, ...layout.lower].filter((id) => isPin(id) && !layout.hidden.includes(id));
}

/** Stands between the two sections where a layout is one list of places. */
const DIVIDER = '|';
const placesOf = (layout: ActivityRailLayout): string[] => [...layout.upper, DIVIDER, ...layout.lower];

/** The ids of `order` that stay where they are in `places`: the heaviest run that stands in the same order in both. */
function settledIn(
  places: readonly string[],
  order: readonly string[],
  weightOf: (id: string) => number
): ReadonlySet<string> {
  const runs: { ids: string[]; weight: number }[] = [];
  for (const [at, id] of order.entries()) {
    let best: (typeof runs)[number] = { ids: [], weight: 0 };
    for (let earlier = 0; earlier < at; earlier += 1)
      if (places.indexOf(order[earlier]) < places.indexOf(id) && runs[earlier].weight > best.weight)
        best = runs[earlier];
    runs.push({ ids: [...best.ids, id], weight: best.weight + weightOf(id) });
  }
  // Of two equal runs the later one stays: the item an older client moved up a single list goes to the upper section.
  return new Set(runs.reduce((best, run) => (run.weight >= best.weight ? run : best), { ids: [], weight: 0 }).ids);
}

/** `places` with every id of `order` that is not settled put right after the one before it in `order`. */
function arranged(places: readonly string[], order: readonly string[], settled: ReadonlySet<string>): string[] {
  const next = places.filter((id) => settled.has(id) || !order.includes(id));
  order.forEach((id, at) => {
    if (settled.has(id)) return;
    const index = at > 0 ? next.indexOf(order[at - 1]) + 1 : next.findIndex((other) => settled.has(other));
    next.splice(index, 0, id);
  });
  return next;
}

function layoutOf(places: readonly string[], isHidden: (id: ActivityRailItemId) => boolean): ActivityRailLayout {
  const divider = places.indexOf(DIVIDER);
  return {
    upper: places.slice(0, divider) as ActivityRailItemId[],
    lower: places.slice(divider + 1) as ActivityRailItemId[],
    hidden: places.filter(isItem).filter(isHidden),
  };
}

/** The one layout two stored values stand for. The pins decide which of their items are visible and in what order; the layout
 *  decides the rest: the sections, the hidden items' places, and usage, statistics and settings. Where the two agree the layout
 *  is unchanged; else the fewest items move. The core stores by the same rule (mixdog-core-config activity_rail.rs); both run
 *  activity_rail_cases.json. */
export function reconcileActivityRailLayout(stored: unknown, pinIds: readonly string[]): ActivityRailLayout {
  const layout = normalizeActivityRailLayout(stored);
  const pins = [...new Set(pinIds)].filter(isItem).filter(isPin);
  const places = placesOf(layout);
  // One item that was visible outweighs any number of newly shown ones.
  const settled = settledIn(places, pins, (id) =>
    layout.hidden.some((hidden) => hidden === id) ? 1 : pins.length + 1
  );
  return layoutOf(arranged(places, pins, settled), (id) =>
    isPin(id) ? !pins.includes(id) : layout.hidden.includes(id)
  );
}

/** What made `next` out of `base`, made on `current`. */
export function replayActivityRailChange(
  base: ActivityRailLayout,
  next: ActivityRailLayout,
  current: ActivityRailLayout
): ActivityRailLayout {
  const order = placesOf(next);
  const settled = settledIn(placesOf(base), order, (id) => (id === DIVIDER ? order.length : 1));
  return layoutOf(arranged(placesOf(current), order, settled), (id) => {
    const hides = next.hidden.includes(id);
    return hides === base.hidden.includes(id) ? current.hidden.includes(id) : hides;
  });
}

const fields = (value: unknown): Record<string, unknown> =>
  value && typeof value === 'object' && !Array.isArray(value) ? (value as Record<string, unknown>) : {};

/** The rail as the `desktop` config subtree stores it, both values of one snapshot. */
export function storedActivityRailState(desktop: unknown): ActivityRailState | null {
  const { activityRailPins, activityRailLayout } = fields(desktop);
  const state = storedPinsState(activityRailPins);
  return state && activityRailLayout !== undefined ? { ...state, layout: activityRailLayout } : state;
}

/** The rail a `config/value/write` of either value saved. */
export function savedActivityRailState(reply: unknown): ActivityRailState | null {
  const { config, values } = fields(reply);
  const { desktop } = fields(config);
  return Object.hasOwn(fields(desktop), 'activityRailPins')
    ? storedActivityRailState(desktop)
    : storedPinsState(Array.isArray(values) ? values[0] : undefined);
}

export interface ActivityRailWrite {
  /** False when the rail had changed since `revision`: nothing was written. */
  saved: boolean;
  /** What the host holds now. */
  state: ActivityRailState | null;
}

const STALE_CODE = 'ACTIVITY_RAIL_STALE';

function isStale(error: unknown): boolean {
  const failure = fields(error);
  return failure.code === STALE_CODE || fields(fields(failure.detail).data).code === STALE_CODE;
}

/** Writes `layout`, made from the rail of `revision`, unless the host's has changed since: `current` then answers that one. */
export async function writeActivityRailLayout(
  call: (method: string, params: unknown) => Promise<unknown>,
  current: () => Promise<ActivityRailState | null>,
  layout: ActivityRailLayout,
  revision: number
): Promise<ActivityRailWrite> {
  try {
    const reply = await call('config/value/write', {
      path: 'desktop.activityRailLayout',
      value: { ...layout, revision },
    });
    const state = savedActivityRailState(reply);
    if (!state) throw new TypeError('The config write did not return a valid activity rail.');
    return { saved: true, state };
  } catch (error) {
    if (!isStale(error)) throw error;
    return { saved: false, state: await current() };
  }
}

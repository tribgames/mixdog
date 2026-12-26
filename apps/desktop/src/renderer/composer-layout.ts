/** What shows around the composer and where: the model the composer and its settings page share. */
import { COMPOSER_STYLES, type ComposerStyle, getComposerStyle } from './composer-style-preference';

/** A new task, before its first message, is arranged apart from a conversation: each has a layout of its own. */
export type LayoutScene = 'conversation' | 'new-task';

/** The rows of a zone share its room and its order of hiding. */
export const ZONES = {
  island: ['island-start', 'island-mid', 'island-end'],
  composer: ['composer-left', 'composer-right'],
  below: ['below-left', 'below-right'],
} as const;
export type Zone = keyof typeof ZONES;
export const ZONE_IDS = Object.keys(ZONES) as Zone[];
export type Place = (typeof ZONES)[Zone][number];
export const PLACES: readonly Place[] = [...ZONES.island, ...ZONES.composer, ...ZONES.below];

/** Every element but the `usage:<subscription key>` ones, which follow the connected providers. */
export const ELEMENTS = [
  'goal',
  'agents',
  'shells',
  'outputs',
  'time',
  'others',
  'schedule',
  'studio',
  'project',
  'route',
  'model',
  'branch',
  'files',
  'git',
  'pull',
  'usage',
  'context',
  'tokens',
  'speed',
  'cache',
  'cost',
  'open:terminal',
  'open:browser',
  'open:files',
  'open:visualize',
] as const;
export type ElementId = (typeof ELEMENTS)[number] | `usage:${string}`;
type SeparatorKind = 'line' | 'dot';
/** What tells of a conversation, and what opens beside one: before the first message there is nothing of it. */
const CONVERSATION_ONLY: readonly string[] = [
  'goal',
  'agents',
  'shells',
  'outputs',
  'time',
  'files',
  'git',
  'pull',
  'tokens',
  'speed',
  'cache',
  'cost',
  'open:terminal',
  'open:browser',
  'open:visualize',
] satisfies ElementId[];
/** Whether an element can show in a scene: the composer draws no other, and its settings offer no other. */
export const appearsIn = (id: string, scene: LayoutScene) =>
  scene === 'conversation' || !CONVERSATION_ONLY.includes(id);
/** Numbered, so that each of several is told apart: `line:1`, `dot:2`. */
type SeparatorId = `${SeparatorKind}:${number}`;
/** Ids that stand together, in order. One this version does not know is kept and never drawn. */
export type Capsule = string[];
/** Only the island has several capsules in a place; elsewhere there is one at most. */
export type Places = Record<Place, Capsule[]>;

export type UsageName = 'letters' | 'words';
export type UsageGraph = 'bar' | 'thick' | 'blocks' | 'dots' | 'steps' | 'column' | 'ring' | 'pie' | 'half';
export type UsageAmount = 'used' | 'left';
export type UsageReset = 'words' | 'letters' | 'mark' | 'mark-letters' | 'clock';
export type ContextTokens = 'used' | 'of';
export type UsagePart = 'logo' | 'name' | 'graph' | 'amount' | 'reset';
export type ContextPart = 'graph' | 'amount' | 'tokens';

export interface UsageFace {
  /** Every limit the Usage page shows, only the one used the most, or the keys of those picked, in the provider's
   *  order. */
  limits: 'all' | 'most' | string[];
  logo: boolean;
  name: UsageName | null;
  graph: UsageGraph | null;
  amount: UsageAmount | null;
  reset: UsageReset | null;
  order: UsagePart[];
}

export interface ContextFace {
  graph: UsageGraph | null;
  amount: UsageAmount | null;
  tokens: ContextTokens | null;
  order: ContextPart[];
}

export interface ComposerLayout {
  places: Places;
  /** The user's own orders, read through `hidingOrder`; a zone without one follows the default. */
  hiding: Partial<Record<Zone, string[]>>;
  /** By subscription key, read through `usageFaceOf`. */
  usage: Record<string, UsageFace>;
  context: ContextFace;
  hideIslandBesidePanel: boolean;
}

export const USAGE_NAMES: readonly UsageName[] = ['letters', 'words'];
export const USAGE_GRAPHS: readonly UsageGraph[] = [
  'bar',
  'thick',
  'blocks',
  'dots',
  'steps',
  'column',
  'ring',
  'pie',
  'half',
];
export const USAGE_AMOUNTS: readonly UsageAmount[] = ['used', 'left'];
export const USAGE_RESETS: readonly UsageReset[] = ['words', 'letters', 'mark', 'mark-letters', 'clock'];
export const CONTEXT_TOKENS: readonly ContextTokens[] = ['used', 'of'];

export const DEFAULT_USAGE_FACE: UsageFace = {
  limits: 'all',
  logo: true,
  name: 'letters',
  graph: 'bar',
  amount: 'used',
  reset: 'words',
  order: ['logo', 'name', 'graph', 'amount', 'reset'],
};
export const DEFAULT_CONTEXT_FACE: ContextFace = {
  graph: 'ring',
  amount: null,
  tokens: null,
  order: ['graph', 'amount', 'tokens'],
};

const ISLAND: Capsule = ['goal', 'agents', 'shells', 'line:1', 'branch', 'files', 'git'];
const READOUT: Capsule = ['tokens', 'dot:1', 'speed', 'dot:2', 'cache'];
const NOTHING: Places = {
  'island-start': [],
  'island-mid': [],
  'island-end': [],
  'composer-left': [],
  'composer-right': [],
  'below-left': [],
  'below-right': [],
};

export const PRESETS = {
  simple: { ...NOTHING, 'island-mid': [ISLAND], 'below-right': [['model', 'context']] },
  basic: { ...NOTHING, 'island-mid': [ISLAND], 'below-left': [READOUT], 'below-right': [['model', 'context']] },
  detail: {
    ...NOTHING,
    'island-mid': [ISLAND],
    'below-left': [READOUT],
    'below-right': [['route', 'line:2', 'model', 'context']],
  },
  two: {
    ...NOTHING,
    'island-mid': [ISLAND],
    'composer-left': [['model', 'context']],
    'below-left': [READOUT],
    'below-right': [['route']],
  },
} satisfies Record<string, Places>;
export type PresetId = keyof typeof PRESETS;
export const PRESET_IDS = Object.keys(PRESETS) as PresetId[];

/** Chosen before the first message, so a new task shows them whatever its layout. */
export const NEW_TASK_PICKERS: Capsule = ['project', 'route', 'branch'];
/** What no width hides in a new task. */
export const NEW_TASK_KEPT: Capsule = [...NEW_TASK_PICKERS, 'model'];
/** Whether a new task's model has to share its room with pickers that never hide either. */
export const holdsModelAndPicker = (ids: Capsule) =>
  ids.includes('model') && ids.some((id) => NEW_TASK_PICKERS.includes(id));
const NEW_TASK: Places = {
  ...NOTHING,
  'below-left': [NEW_TASK_PICKERS],
  'below-right': [['model', 'context']],
};
const NEW_TASK_TWO: Places = {
  ...NOTHING,
  'composer-left': [['model', 'context']],
  'below-left': [NEW_TASK_PICKERS],
};
/** A phone's narrow line has the pickers over the field. */
const PHONE_NEW_TASK_TWO: Places = {
  ...NOTHING,
  'island-start': [NEW_TASK_PICKERS],
  'composer-left': [['model', 'context']],
};
/** A phone's conversation in each of its earlier styles. */
const PHONE_LOOKS: Record<ComposerStyle, Places> = {
  simple: { ...PRESETS.two, 'below-left': [], 'below-right': [] },
  basic: { ...PRESETS.two, 'below-right': [] },
  detail: PRESETS.two,
};

/** The presets that differ in a scene: a new task has no readouts and no route label, so it has the same look in all but
 *  `two`. */
export const SCENE_PRESETS: Record<LayoutScene, readonly PresetId[]> = {
  conversation: PRESET_IDS,
  'new-task': ['basic', 'two'],
};

function presetPlaces(scene: LayoutScene, preset: PresetId, phone: boolean): Places {
  if (scene === 'conversation') return PRESETS[preset];
  if (preset !== 'two') return NEW_TASK;
  return phone ? PHONE_NEW_TASK_TWO : NEW_TASK_TWO;
}

/** Until a layout is stored. A conversation starts from what the earlier style names; that style never changed a new
 *  task. */
function firstPlaces(scene: LayoutScene, phone: boolean): Places {
  if (scene === 'new-task') return phone ? PHONE_NEW_TASK_TWO : NEW_TASK;
  return (phone ? PHONE_LOOKS : PRESETS)[getComposerStyle()];
}

/** First to go first. Each zone's default order is this one, of the elements it holds. */
const DEFAULT_HIDING = [
  'open:files',
  'open:visualize',
  'open:browser',
  'open:terminal',
  'cost',
  'tokens',
  'speed',
  'cache',
  'time',
  'project',
  'pull',
  'outputs',
  'studio',
  'schedule',
  'git',
  'branch',
  'files',
  'route',
  'usage:*',
  'usage',
  'shells',
  'agents',
  'goal',
  'others',
  'context',
  'model',
];

export function isElement(id: string): id is ElementId {
  return id.startsWith('usage:') || (ELEMENTS as readonly string[]).includes(id);
}

/** The usage of the provider in use, or of a named one. */
export const isUsage = (id: string) => id === 'usage' || id.startsWith('usage:');

export function separatorKind(id: string): SeparatorKind | null {
  const kind = /^(line|dot):\d+$/.exec(id)?.[1];
  return kind ? (kind as SeparatorKind) : null;
}

const isSeparator = (id: string) => separatorKind(id) !== null;
const partsNothingAtAll = (capsule: Capsule) => capsule.every(isSeparator);

function mapPlaces(change: (place: Place) => Capsule[]): Places {
  return Object.fromEntries(PLACES.map((place) => [place, change(place)])) as Places;
}

export function placeOf(layout: ComposerLayout, id: string): Place | null {
  return PLACES.find((place) => layout.places[place].some((capsule) => capsule.includes(id))) ?? null;
}

export const zoneOf = (place: Place) => ZONE_IDS.find((zone) => place.startsWith(zone)) as Zone;

/** The next line or dot to offer: one the layout does not hold. */
export function spareSeparator(layout: ComposerLayout, kind: SeparatorKind): SeparatorId {
  let number = 1;
  while (placeOf(layout, `${kind}:${number}`)) number += 1;
  return `${kind}:${number}`;
}

/** The separators of a capsule that part nothing among what shows: at an edge, or right after another one. */
export function idleSeparators(capsule: Capsule, isShown: (id: string) => boolean = () => true): string[] {
  const shown = capsule.filter((id) => isSeparator(id) || isShown(id));
  return shown.filter(
    (id, at) => isSeparator(id) && (!at || isSeparator(shown[at - 1]) || partsNothingAtAll(shown.slice(at + 1)))
  );
}

/** What is drawn of a place: the elements that show, the separators between them, no empty capsule. */
export function drawnCapsules(capsules: Capsule[], isShown: (id: string) => boolean): Capsule[] {
  return capsules
    .map((capsule) => {
      const idle = idleSeparators(capsule, isShown);
      return capsule.filter((id) => (isSeparator(id) ? !idle.includes(id) : isShown(id)));
    })
    .filter((capsule) => capsule.length > 0);
}

/** The middle dot that travels with an element: the one ahead of it, else the one behind it. One that parts its
 *  neighbours without it stays. */
function dotOf(capsule: Capsule, id: string): string | null {
  if (isSeparator(id)) return null;
  const at = capsule.indexOf(id);
  const beside = [capsule[at - 1], capsule[at + 1]].filter(Boolean);
  if (!beside.every(isSeparator)) return null;
  return beside.find((other) => separatorKind(other) === 'dot') ?? null;
}

/** A place while `id` is held: without it and its dot. The indices of a `DropTarget` count in this. */
export function capsulesWithout(layout: ComposerLayout, place: Place, id: string): Capsule[] {
  return layout.places[place]
    .map((capsule) => {
      if (!capsule.includes(id)) return capsule;
      const dot = dotOf(capsule, id);
      return capsule.filter((other) => other !== id && other !== dot);
    })
    .filter((capsule) => !partsNothingAtAll(capsule));
}

/** Into a capsule at an index, or as a capsule of its own at `beside` among those of the place (outside the island,
 *  where a place has one capsule, that is its start or its end). */
export type DropTarget = { place: Place; capsule: number; index: number } | { place: Place; beside: number };

function insert(capsules: Capsule[], target: DropTarget, id: string, dot: string | null): Capsule[] {
  let [at, index] = 'capsule' in target ? [target.capsule, target.index] : [target.beside, -1];
  if (index < 0 && capsules.length && zoneOf(target.place) !== 'island') {
    index = at > 0 ? capsules[0].length : 0;
    at = 0;
  }
  const capsule = capsules[at];
  if (index < 0 || !capsule) return capsules.toSpliced(at, 0, [id]);
  let items = [id];
  if (dot && index > 0 && !isSeparator(capsule[index - 1])) items = [dot, id];
  else if (dot && index < capsule.length && !isSeparator(capsule[index])) items = [id, dot];
  return capsules.with(at, capsule.toSpliced(index, 0, ...items));
}

/** Puts an element or a separator somewhere, from wherever it was; null takes it out. */
export function moveItem(layout: ComposerLayout, id: string, target: DropTarget | null): ComposerLayout {
  const from = placeOf(layout, id);
  const home = from ? (layout.places[from].find((capsule) => capsule.includes(id)) ?? []) : [];
  const kin = home.filter((other) => other !== id && !isSeparator(other));
  const places = mapPlaces((place) => capsulesWithout(layout, place, id));
  if (target) {
    const sameZone = from !== null && zoneOf(from) === zoneOf(target.place);
    places[target.place] = insert(places[target.place], target, id, sameZone ? dotOf(home, id) : null);
  }
  // What parted it from those it left goes too.
  const left = (capsule: Capsule) =>
    !isSeparator(id) && !capsule.includes(id) && capsule.some((other) => kin.includes(other));
  return {
    ...layout,
    places: mapPlaces((place) =>
      places[place]
        .map((capsule) => {
          if (!left(capsule)) return capsule;
          const idle = idleSeparators(capsule);
          return capsule.filter((other) => !idle.includes(other));
        })
        .filter((capsule) => !partsNothingAtAll(capsule))
    ),
  };
}

/** Starts over from a preset: its places, the default faces and orders of hiding. */
export function applyPreset(
  layout: ComposerLayout,
  preset: PresetId,
  scene: LayoutScene = 'conversation',
  phone = false
): ComposerLayout {
  return {
    ...layout,
    places: presetPlaces(scene, preset, phone),
    hiding: {},
    usage: {},
    context: DEFAULT_CONTEXT_FACE,
  };
}

/** Whether two layouts put the same in the same places, whichever lines and dots stand in them. */
function alike(some: Places, others: Places): boolean {
  const text = (places: Places) =>
    JSON.stringify(PLACES.map((place) => places[place].map((capsule) => capsule.map((id) => separatorKind(id) ?? id))));
  return text(some) === text(others);
}

/** Whether a scene still has the places it starts with. */
export const hasFirstPlaces = (layout: ComposerLayout, scene: LayoutScene, phone = false) =>
  alike(firstPlaces(scene, phone), layout.places);

/** The preset whose places these are. */
export function presetOf(layout: ComposerLayout, scene: LayoutScene = 'conversation', phone = false): PresetId | null {
  return SCENE_PRESETS[scene].find((preset) => alike(presetPlaces(scene, preset, phone), layout.places)) ?? null;
}

/** The phone's own look whose places these are, as long as the user set nothing else either; a phone draws it in its own
 *  way, where nothing hides. */
export function phoneLook(layout: ComposerLayout, scene: LayoutScene): ComposerStyle | null {
  const plain = !Object.keys(layout.hiding).length;
  if (!plain || JSON.stringify(layout.context) !== JSON.stringify(DEFAULT_CONTEXT_FACE)) return null;
  if (scene === 'new-task') return alike(PHONE_NEW_TASK_TWO, layout.places) ? 'detail' : null;
  return COMPOSER_STYLES.find((style) => alike(PHONE_LOOKS[style], layout.places)) ?? null;
}

export function usageFaceOf(layout: ComposerLayout, subscription: string): UsageFace {
  return layout.usage[subscription] ?? DEFAULT_USAGE_FACE;
}

const usageShows = (face: UsageFace) => Boolean(face.name || face.graph || face.amount || face.reset);
const contextShows = (face: ContextFace) => Boolean(face.graph || face.amount || face.tokens);

/** The layout as it was when the change would leave nothing to show. */
export function editUsageFace(
  layout: ComposerLayout,
  subscription: string,
  change: Partial<UsageFace>
): ComposerLayout {
  const face = { ...usageFaceOf(layout, subscription), ...change };
  if (!face.limits.length) face.limits = DEFAULT_USAGE_FACE.limits;
  return usageShows(face) ? { ...layout, usage: { ...layout.usage, [subscription]: face } } : layout;
}

/** The layout as it was when the change would leave nothing to show. */
export function editContextFace(layout: ComposerLayout, change: Partial<ContextFace>): ComposerLayout {
  const context = { ...layout.context, ...change };
  return contextShows(context) ? { ...layout, context } : layout;
}

const rankOf = (id: string) => DEFAULT_HIDING.indexOf(id.startsWith('usage:') ? 'usage:*' : id);
const elementsIn = (layout: ComposerLayout, zone: Zone) =>
  ZONES[zone].flatMap((place) => layout.places[place].flat()).filter(isElement);

/** The user's order with each element it does not name yet right after the one that goes just before it by default. */
function wholeOrder(layout: ComposerLayout, zone: Zone): string[] {
  const order = [...(layout.hiding[zone] ?? [])];
  for (const id of elementsIn(layout, zone)) {
    if (order.includes(id)) continue;
    const before = order.filter((other) => isElement(other) && rankOf(other) <= rankOf(id));
    const last = Math.max(...before.map(rankOf));
    order.splice(order.findLastIndex((other) => isElement(other) && rankOf(other) === last) + 1, 0, id);
  }
  return order;
}

/** The elements a zone holds, first to hide first. The composer zone holds one exactly when the field has two rows. */
export function hidingOrder(layout: ComposerLayout, zone: Zone): string[] {
  const held: string[] = elementsIn(layout, zone);
  return wholeOrder(layout, zone).filter((id) => held.includes(id));
}

/** Gives an element another turn: `index` counts in the zone's order without it. */
export function moveInHiding(layout: ComposerLayout, zone: Zone, id: string, index: number): ComposerLayout {
  const held = hidingOrder(layout, zone);
  if (!held.includes(id)) return layout;
  const next = held.filter((other) => other !== id).toSpliced(index, 0, id);
  let at = 0;
  const order = wholeOrder(layout, zone).map((other) => (held.includes(other) ? next[at++] : other));
  return { ...layout, hiding: { ...layout.hiding, [zone]: order } };
}

/**
 * How far a zone is folded, each step on top of those before it: 1 usage without its reset time; 2 without its name
 * (with several limits: its graph); 3 words as icons and figures; 4 usage without its graph, and with several limits
 * only the one used the most, and a waiting resume without its model; 5 usage without its name, and the goal without its
 * time. Hiding comes after the last.
 */
export type FoldStep = 0 | 1 | 2 | 3 | 4 | 5;
const FOLD_STEPS: readonly FoldStep[] = [0, 1, 2, 3, 4, 5];

export interface ZoneFit {
  step: FoldStep;
  hidden: readonly string[];
}

export interface ZoneMeasure {
  room: number;
  /** Each element's width at step 0, 1, …; a shorter list stays at its last. One without widths is not drawn. */
  widths: ReadonlyMap<string, readonly number[]>;
  spacing: {
    line: number;
    dot: number;
    /** Between two items of a capsule, separators included. */
    items: number;
    /** What a capsule adds around its items. */
    capsule: number;
    capsules: number;
    /** Between the places of the zone. */
    places: number;
  };
  /** Elements that must not hide, such as the pickers of a new task. */
  keep?: readonly string[];
  /** Places that do not fit side by side stand in rows of their own, and one that holds the model with pickers takes two
   *  (ComposerView.wraps). */
  wraps?: boolean;
  /** The room taken at step 0, 1, … by what stands in the zone whatever its layout says; it never hides. */
  fixed?: readonly number[];
  /** The fit the zone shows: what gave way in it comes back only with `spare` px of room left over. */
  shown?: ZoneFit;
  spare?: number;
}

const widthAt = (widths: readonly number[], step: FoldStep) => widths[Math.min(step, widths.length - 1)] ?? 0;
const inRow = (widths: number[], gap: number) =>
  widths.reduce((sum, width) => sum + width, 0) + gap * Math.max(0, widths.length - 1);

/** How many rows a wrapping place breaks into. */
function rowsOf(widths: number[], gap: number, room: number): number {
  let rows = 1;
  let taken = 0;
  for (const width of widths) {
    if (taken > 0 && taken + gap + width > room) {
      rows += 1;
      taken = width;
    } else taken += (taken > 0 ? gap : 0) + width;
  }
  return rows;
}

/** The first step at which a zone fits its room, and past the last one which elements hide; the last that shows
 *  stays. */
export function fitZone(
  layout: ComposerLayout,
  zone: Zone,
  { room, widths, spacing, keep = [], wraps = false, fixed = [], shown, spare = 0 }: ZoneMeasure
): ZoneFit {
  const order = hidingOrder(layout, zone).filter((id) => widths.get(id)?.length);
  const hidden: string[] = [];
  const isShown = (id: string) => order.includes(id) && !hidden.includes(id);
  const widthOf = (id: string, step: FoldStep) => {
    const kind = separatorKind(id);
    return kind ? spacing[kind] : widthAt(widths.get(id) ?? [], step);
  };
  const roomAt = (step: FoldStep) => {
    const returns = shown && (step < shown.step || shown.hidden.some(isShown));
    return room - widthAt(fixed, step) - (returns ? spare : 0);
  };
  const fitsAlone = (place: Place, step: FoldStep) => {
    const ids = drawnCapsules(layout.places[place], isShown).flat();
    const own = ids.map((id) => widthOf(id, step));
    const free = roomAt(step);
    if (!holdsModelAndPicker(ids)) return inRow(own, spacing.items) <= free;
    return own.every((width) => width <= free) && rowsOf(own, spacing.items, free) <= 2;
  };
  const fits = (step: FoldStep) => {
    const places = ZONES[zone]
      .map((place) => drawnCapsules(layout.places[place], isShown))
      .filter((capsules) => capsules.length > 0)
      .map((capsules) =>
        inRow(
          capsules.map(
            (capsule) =>
              spacing.capsule +
              inRow(
                capsule.map((id) => widthOf(id, step)),
                spacing.items
              )
          ),
          spacing.capsules
        )
      );
    if (inRow(places, spacing.places) <= roomAt(step)) return true;
    return wraps && ZONES[zone].every((place) => fitsAlone(place, step));
  };
  const step = FOLD_STEPS.find(fits);
  if (step !== undefined) return { step, hidden };
  for (const id of order) {
    if (fits(5) || hidden.length === order.length - 1) break;
    const crowded = !wraps || !fitsAlone(placeOf(layout, id) as Place, 5);
    if (crowded && !keep.includes(id)) hidden.push(id);
  }
  return { step: 5, hidden };
}

/** A phone's are apart, so a foldable or a tablet has one for its narrow form and one for its wide form. */
const keyOf = (scene: LayoutScene, phone: boolean) =>
  `mixdog.desktop.${phone ? 'phone-' : ''}${scene === 'new-task' ? 'new-task-' : ''}composer-layout.v1`;
const LAYOUT_KEYS = [false, true].flatMap((phone) => [keyOf('conversation', phone), keyOf('new-task', phone)]);
const CHANGE_EVENT = 'mixdog:composer-layout-changed';

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value);
const stringsOf = (value: unknown): string[] =>
  Array.isArray(value) ? [...new Set(value.filter((one) => typeof one === 'string' && one !== ''))] : [];

function readPlaces(stored: Record<string, unknown>): Places {
  const seen = new Set<string>();
  return mapPlaces((place) => {
    const listed = stored[place];
    const capsules = (Array.isArray(listed) ? listed : []).map((capsule) =>
      stringsOf(capsule).filter((id) => !seen.has(id) && seen.add(id))
    );
    return (zoneOf(place) === 'island' ? capsules : [capsules.flat()]).filter((capsule) => !partsNothingAtAll(capsule));
  });
}

function readChoice<T extends string>(stored: unknown, choices: readonly T[], otherwise: T | null): T | null {
  return stored === null ? null : (choices.find((choice) => choice === stored) ?? otherwise);
}

function readOrder<T extends string>(stored: unknown, parts: T[]): T[] {
  const known = stringsOf(stored).filter((part): part is T => (parts as string[]).includes(part));
  return [...new Set([...known, ...parts])];
}

function readUsageFace(stored: unknown): UsageFace {
  const plain = DEFAULT_USAGE_FACE;
  if (!isRecord(stored)) return plain;
  const picked = stringsOf(stored.limits);
  const face: UsageFace = {
    limits: stored.limits === 'most' ? 'most' : picked.length ? picked : plain.limits,
    logo: typeof stored.logo === 'boolean' ? stored.logo : plain.logo,
    name: readChoice(stored.name, USAGE_NAMES, plain.name),
    graph: readChoice(stored.graph, USAGE_GRAPHS, plain.graph),
    amount: readChoice(stored.amount, USAGE_AMOUNTS, plain.amount),
    reset: readChoice(stored.reset, USAGE_RESETS, plain.reset),
    order: readOrder(stored.order, plain.order),
  };
  return usageShows(face) ? face : plain;
}

function readContextFace(stored: unknown): ContextFace {
  const plain = DEFAULT_CONTEXT_FACE;
  if (!isRecord(stored)) return plain;
  const face: ContextFace = {
    graph: readChoice(stored.graph, USAGE_GRAPHS, plain.graph),
    amount: readChoice(stored.amount, USAGE_AMOUNTS, plain.amount),
    tokens: readChoice(stored.tokens, CONTEXT_TOKENS, plain.tokens),
    order: readOrder(stored.order, plain.order),
  };
  return contextShows(face) ? face : plain;
}

function parseLayout(raw: string | null, scene: LayoutScene, phone: boolean, first: Places): ComposerLayout {
  let stored: unknown = null;
  try {
    stored = JSON.parse(raw ?? 'null');
  } catch {
    // An unreadable layout is the default one.
  }
  const value = isRecord(stored) ? stored : {};
  const preset = SCENE_PRESETS[scene].find((id) => id === value.preset);
  const named = preset ? presetPlaces(scene, preset, phone) : first;
  const hiding: ComposerLayout['hiding'] = {};
  for (const zone of ZONE_IDS) {
    const order = isRecord(value.hiding) ? stringsOf(value.hiding[zone]) : [];
    if (order.length) hiding[zone] = order;
  }
  return {
    places: isRecord(value.places) ? readPlaces(value.places) : named,
    hiding,
    usage: Object.fromEntries(
      Object.entries(isRecord(value.usage) ? value.usage : {}).map(([key, face]) => [key, readUsageFace(face)])
    ),
    context: readContextFace(value.context),
    hideIslandBesidePanel: value.hideIslandBesidePanel !== false,
  };
}

/** An untouched preset is stored by its name, so a later version of it reaches those who use it. */
function storedForm({ places, ...rest }: ComposerLayout, scene: LayoutScene, phone: boolean) {
  const own = JSON.stringify(mapPlaces((place) => places[place]));
  const preset = SCENE_PRESETS[scene].find((id) => JSON.stringify(presetPlaces(scene, id, phone)) === own);
  return preset ? { preset, ...rest } : { places, ...rest };
}

/** By key. */
const held = new Map<string, { raw: string | null; first: Places; layout: ComposerLayout }>();
/** A layout that could not be stored holds in memory for this window. */
const unstored = new Map<string, ComposerLayout>();

/** The same object until the scene's layout changes, as `useSyncExternalStore` needs. `phone` asks for the layout this
 *  device has in the phone's form. */
export function getComposerLayout(scene: LayoutScene = 'conversation', phone = false): ComposerLayout {
  const key = keyOf(scene, phone);
  const kept = unstored.get(key);
  if (kept) return kept;
  let raw: string | null = null;
  try {
    raw = window.localStorage.getItem(key);
  } catch {
    // Without storage the layout is the default one.
  }
  const first = firstPlaces(scene, phone);
  const last = held.get(key);
  if (last && last.raw === raw && last.first === first) return last.layout;
  const layout = parseLayout(raw, scene, phone, first);
  held.set(key, { raw, first, layout });
  return layout;
}

/** False when the layout holds for this window only. */
export function setComposerLayout(layout: ComposerLayout, scene: LayoutScene = 'conversation', phone = false): boolean {
  const key = keyOf(scene, phone);
  try {
    window.localStorage.setItem(key, JSON.stringify(storedForm(layout, scene, phone)));
    unstored.delete(key);
  } catch {
    unstored.set(key, layout);
  }
  window.dispatchEvent(new window.Event(CHANGE_EVENT));
  return !unstored.has(key);
}

export function subscribeComposerLayout(listener: () => void): () => void {
  const onStorage = (event: StorageEvent) => {
    const changed = LAYOUT_KEYS.filter((key) => event.key === key || event.key === null);
    if (!changed.length) return;
    for (const key of changed) unstored.delete(key);
    listener();
  };
  window.addEventListener(CHANGE_EVENT, listener);
  window.addEventListener('storage', onStorage);
  return () => {
    window.removeEventListener(CHANGE_EVENT, listener);
    window.removeEventListener('storage', onStorage);
  };
}

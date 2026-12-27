/** The user's layout as one composer draws it: what stands there besides the user's own elements, and what the
 *  conversation leaves out. The widths decide nothing here (composer-zone-fit.ts does). */
import {
  appearsIn,
  type Capsule,
  type ComposerLayout,
  hasFirstPlaces,
  holdsModelAndPicker,
  isElement,
  NEW_TASK_KEPT,
  NEW_TASK_PICKERS,
  phoneLook,
  type Place,
  placeOf,
  PLACES,
  type Zone,
  ZONES,
} from './composer-layout';
import type { ComposerStyle } from './composer-style-preference';
import type { SessionRailCategory } from './session-rail-folds';

/** What always shows, whatever the layout: no element of it, so it takes no turn in hiding. */
export const COMMAND_INPUT = 'command-input';
export const QUOTA_RESUME = 'quota-resume';
export const SERVER_ACCOUNT = 'server-account';
export const isPinned = (id: string) => id === COMMAND_INPUT || id === QUOTA_RESUME || id === SERVER_ACCOUNT;

const READOUTS = ['tokens', 'speed', 'cache'];

/** The sections of the session panel that hold what an element shows; the panel has nothing of one not listed. */
const PANEL_SECTIONS: Readonly<Record<string, readonly SessionRailCategory[]>> = {
  goal: ['goal', 'todo'],
  agents: ['agents'],
  shells: ['shells'],
  outputs: ['outputs'],
  project: ['info'],
  route: ['info'],
  model: ['info'],
  branch: ['info'],
  tokens: ['info'],
  speed: ['info'],
  cache: ['info'],
  context: ['context'],
  files: ['changes'],
  git: ['git'],
};
/** What a layout nobody arranged leaves out beside the panel, its section hidden or not. */
const OUT_AT_FIRST = [...READOUTS, 'context'];

export interface ComposerSurface {
  /** Drawn on a phone, which has a layout of its own. */
  phone?: boolean;
  /** A new task: nothing is sent yet, and its layout is its own. */
  draft?: boolean;
  /** A bot's chat or a group room, which has a few of the elements only. */
  chat?: boolean;
  /** A group room: each member has its own model, so neither the model, its context nor its account shows. */
  room?: boolean;
  /** Beside the session panel: the sections the user hid in it. */
  hiddenInPanel?: readonly SessionRailCategory[];
  /** Beside that panel, with "Hide the island" on: only what the panel leaves out. */
  islandBesidePanel?: boolean;
  commandInput?: boolean;
  quotaResume?: boolean;
  serverAccount?: boolean;
}

export interface ComposerView {
  layout: ComposerLayout;
  /** The elements no width hides. */
  keep: readonly string[];
  /** The row that takes more rows where it runs out of room: a new task's that holds its model with its pickers, none of
   *  which may hide. */
  wraps: Zone | null;
  /** The phone's own look this is, if it is one: drawn in the phone's fixed way, not by the zones. */
  look: ComposerStyle | null;
}

/** The one readout a bot's chat has, its routines, stands where the first of the readouts does. */
function routineReadout(layout: ComposerLayout): string | undefined {
  const held = PLACES.flatMap((place) => layout.places[place].flat());
  return held.find((id) => READOUTS.includes(id));
}

const zoneHas = ({ layout }: ComposerView, zone: Zone, wanted: (id: string) => boolean) =>
  ZONES[zone].some((place) => layout.places[place].some((capsule) => capsule.some(wanted)));

/** Whether the zone holds an element. The field has two rows exactly when its own does. */
export const zoneHolds = (view: ComposerView, zone: Zone): boolean => zoneHas(view, zone, isElement);

/** Whether anything stands in the zone, what always shows included. */
export const zoneDraws = (view: ComposerView, zone: Zone): boolean =>
  zoneHas(view, zone, (id) => isElement(id) || isPinned(id));

/** Whether an element stands in the field or under it. */
export const inLine = ({ layout }: ComposerView, id: string): boolean => {
  const place = placeOf(layout, id);
  return place !== null && !zonePlaces('island').includes(place);
};

const zonePlaces = (zone: Zone): readonly Place[] => ZONES[zone];

function changePlaces(
  layout: ComposerLayout,
  places: readonly Place[],
  change: (capsules: Capsule[], place: Place) => Capsule[]
): ComposerLayout {
  const next = { ...layout.places };
  for (const place of places) next[place] = change(next[place], place);
  return { ...layout, places: next };
}

const only = (layout: ComposerLayout, places: readonly Place[], isKept: (id: string) => boolean) =>
  changePlaces(layout, places, (capsules) =>
    capsules
      .map((capsule) => capsule.filter((id) => !isElement(id) || isKept(id)))
      .filter((capsule) => capsule.some(isElement))
  );

const atStart = (layout: ComposerLayout, place: Place, ids: Capsule) =>
  changePlaces(layout, [place], ([first = [], ...rest]) => [[...ids, ...first], ...rest]);

/** Whether the session panel beside the conversation shows all of these sections; a new task's has the Info only. */
const panelShows = ({ hiddenInPanel, draft }: ComposerSurface, sections: readonly SessionRailCategory[]) =>
  hiddenInPanel !== undefined && sections.every((id) => !hiddenInPanel.includes(id) && (!draft || id === 'info'));

/** Whether that panel has the pickers: the model's, the route's, the project's and the branch's. */
export const panelPicks = (surface: ComposerSurface) => panelShows(surface, ['info']);

export function composerView(layout: ComposerLayout, surface: ComposerSurface): ComposerView {
  const line = [...zonePlaces('composer'), ...zonePlaces('below')];
  let shown = layout;
  if (surface.chat) {
    const routed = surface.room ? [] : ['model', 'context'];
    const chat = ['goal', 'agents', 'shells', ...routed, routineReadout(shown)];
    shown = only(shown, PLACES, (id) => chat.includes(id));
  }
  const picksInPanel = panelPicks(surface);
  if (surface.hiddenInPanel) {
    const first = hasFirstPlaces(layout, surface.draft ? 'new-task' : 'conversation', surface.phone);
    shown = only(shown, line, (id) => {
      if (first && OUT_AT_FIRST.includes(id)) return false;
      return !PANEL_SECTIONS[id] || !panelShows(surface, PANEL_SECTIONS[id]);
    });
  }
  if (surface.islandBesidePanel) {
    const inIsland = (id: string) => zonePlaces('island').some((place) => place === placeOf(shown, id));
    // The line, drawn while the panel does not show them itself, has the two the hidden island held.
    const [route, model] = ['route', 'model'].map((id) => (!picksInPanel && inIsland(id) ? [id] : []));
    const kept = (['goal', 'shells'] as const).filter(
      (id) => !panelShows(surface, [id]) && !line.some((place) => place === placeOf(shown, id))
    );
    shown = changePlaces(shown, zonePlaces('island'), (_, place) =>
      place === 'island-mid' && kept.length ? [[...kept]] : []
    );
    if (route.length + model.length > 0) {
      shown = changePlaces(shown, ['below-right'], ([first = []]) => [[...route, ...first, ...model]]);
    }
  }
  let pickers: string[] = [];
  if (surface.draft) {
    shown = only(shown, PLACES, (id) => appearsIn(id, 'new-task'));
    if (!picksInPanel) pickers = NEW_TASK_PICKERS.filter((id) => !placeOf(shown, id));
  } else if (surface.hiddenInPanel && !picksInPanel && !surface.chat && !placeOf(shown, 'branch')) {
    pickers = ['branch'];
  }
  if (pickers.length) shown = atStart(shown, 'below-left', pickers);
  if (surface.serverAccount && !surface.room) {
    const place = placeOf(shown, 'model');
    if (place) {
      shown = changePlaces(shown, [place], (capsules) =>
        capsules.map((capsule) => capsule.flatMap((id) => (id === 'model' ? [SERVER_ACCOUNT, id] : [id])))
      );
    } else if (!picksInPanel) shown = atStart(shown, 'below-right', [SERVER_ACCOUNT]);
  }
  if (surface.quotaResume) shown = atStart(shown, 'island-mid', [QUOTA_RESUME]);
  if (surface.commandInput) shown = atStart(shown, 'island-mid', [COMMAND_INPUT]);
  const look = surface.phone ? phoneLook(layout, surface.draft ? 'new-task' : 'conversation') : null;
  if (!surface.draft) return { layout: shown, keep: [], wraps: null, look };
  const rows = ['composer', 'below'] as const;
  const wraps = rows.find((zone) => holdsModelAndPicker(ZONES[zone].flatMap((place) => shown.places[place].flat())));
  return { layout: shown, keep: NEW_TASK_KEPT, wraps: wraps ?? null, look };
}

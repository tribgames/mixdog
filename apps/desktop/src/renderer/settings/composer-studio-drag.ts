import {
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
  type RefObject,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';
import {
  type Capsule,
  capsulesWithout,
  type ComposerLayout,
  type DropTarget,
  hidingOrder,
  moveItem,
  type Place,
  placeOf,
  type Zone,
  ZONES,
} from '../composer-layout';
import { type DragLift, liftItem } from '../drag-lift';
import { TOUCH_SLOP_PX } from '../remote-touch-gestures';
import { useStableCallback } from '../use-stable-callback';
import { PIECE } from './composer-studio-elements';
import { giveTurn, standsAlone } from './composer-studio-moves';

type Root = RefObject<HTMLElement | null>;

const THRESHOLD_PX = 4;
/** Off every place by no more than this still counts as over the nearest one. */
const REACH = { besideCapsules: 30, aboveIsland: 26, underLine: 22, edge: 4 };
/** A finger this near to a capsule's end is beside it: nothing of an element stands there. */
const CAPSULE_END = 10;
/** Passing over the field on the way up must not make it grow under the pointer: it grows for one that stays. */
const DWELL_MS = 140;
const GLIDE = 'composer-studio-glide';
const GLIDE_TIMING: KeyframeAnimationOptions = { id: GLIDE, duration: 300, easing: 'cubic-bezier(0.2, 0.9, 0.2, 1)' };

interface Hold {
  lift(id: string): void;
  /** `touch`: held on a phone by a finger or a pen, which cover what they point at. */
  move(x: number, y: number, touch: boolean): void;
  end(dropped: boolean): void;
}

/** The page stays still under a finger that holds something. */
const stayStill = (event: TouchEvent) => {
  if (event.cancelable) event.preventDefault();
};

/** What the hand carries: the chip itself, or what is lifted off the preview as the chip it would be. */
function pieceOf(source: HTMLElement): HTMLElement {
  const drawn = source.querySelector('.composer-studio-drawn');
  if (!drawn) return source.cloneNode(true) as HTMLElement;
  const [piece, pill, segment] = ['span', 'span', 'span'].map((tag) => document.createElement(tag));
  piece.className = PIECE.className;
  piece.dataset.mode = PIECE['data-mode'];
  pill.className = 'composer-island-pill';
  // An element brings its own control's box along; a separator has none.
  if (source.dataset.separator) segment.className = 'composer-island-seg';
  else segment.className = 'composer-studio-drawn';
  segment.append(...(drawn.cloneNode(true) as HTMLElement).childNodes);
  pill.append(segment);
  piece.append(pill);
  return piece;
}

/** A press on something in `root` that lifts it once the pointer moves, or on a phone once a finger has held still, so that
 *  a swipe still scrolls the page. The page may redraw what is held somewhere else meanwhile, so the card pictures a copy
 *  of it that stays in `stand`. Escape, a lost button, a pointer taken away or the window losing focus let go of it where
 *  it was; so do, for a finger on a phone, a second one, a turn of the screen and the page going to the background. */
function useHold(root: Root, stand: Root, phone: boolean, hold: Hold) {
  const press = useRef<{
    id: string;
    pointerId: number;
    /** A finger or a pen on a phone. */
    touch: boolean;
    x: number;
    y: number;
    source: HTMLElement;
  } | null>(null);
  const card = useRef<DragLift | null>(null);
  const unfollow = useRef<(() => void) | null>(null);
  const dragged = useRef(false);

  const finish = useStableCallback((dropped: boolean) => {
    press.current?.source.removeEventListener('touchmove', stayStill);
    press.current = null;
    unfollow.current?.();
    unfollow.current = null;
    if (!card.current) return;
    card.current.end();
    card.current = null;
    stand.current?.replaceChildren();
    hold.end(dropped);
  });
  const lift = (held: NonNullable<typeof press.current>): boolean => {
    if (!root.current || !stand.current) return false;
    try {
      root.current.setPointerCapture(held.pointerId);
    } catch {
      return false;
    }
    dragged.current = true;
    // Once the page has redrawn it somewhere else, the touches of what was pressed reach no one but itself.
    if (held.touch) held.source.addEventListener('touchmove', stayStill, { passive: false });
    window.getSelection()?.removeAllRanges();
    const from = held.source.getBoundingClientRect();
    const copy = pieceOf(held.source);
    stand.current.replaceChildren(copy);
    const own = copy.getBoundingClientRect();
    // Held where it was pressed.
    const grabbed = from.width ? (held.x - from.left) / from.width : 0;
    stand.current.style.left = `${held.x - own.width * grabbed}px`;
    stand.current.style.top = `${held.y - own.height / 2}px`;
    card.current = liftItem(copy, { clientX: held.x, clientY: held.y });
    hold.lift(held.id);
    return true;
  };
  const onMove = useStableCallback((event: PointerEvent) => {
    const held = press.current;
    if (!held || event.pointerId !== held.pointerId) return;
    if (!(event.buttons & 1)) return finish(false);
    if (!card.current) {
      const gone = Math.hypot(event.clientX - held.x, event.clientY - held.y);
      if (held.touch) return gone > TOUCH_SLOP_PX ? finish(false) : undefined;
      if (gone < THRESHOLD_PX) return;
      if (!lift(held)) return finish(false);
    }
    card.current?.move(event.clientX, event.clientY);
    hold.move(event.clientX, event.clientY, held.touch);
  });
  const onUp = useStableCallback((event: PointerEvent) => {
    if (event.pointerId === press.current?.pointerId) finish(event.type === 'pointerup');
  });
  const onKey = useStableCallback((event: KeyboardEvent) => {
    if (event.key !== 'Escape' || !card.current) return;
    event.preventDefault();
    event.stopPropagation();
    finish(false);
  });
  const onLost = useStableCallback((event: PointerEvent) => {
    // At the lift a finger leaves what it pressed for the page: only the page losing it ends the hold.
    if (event.target === root.current && event.pointerId === press.current?.pointerId) finish(false);
  });
  const onBlur = useStableCallback(() => finish(false));
  const onDisturbed = useStableCallback((event: Event) => {
    if (!press.current?.touch || (event.type === 'visibilitychange' && document.visibilityState !== 'hidden')) return;
    finish(false);
  });
  useEffect(() => () => finish(false), [finish]);
  // What a drag's release may click is its own only until the next press, wherever that is.
  useEffect(() => {
    const onPress = (event: PointerEvent) => {
      if (press.current && event.pointerId !== press.current.pointerId) return onDisturbed(event);
      dragged.current = false;
    };
    window.addEventListener('pointerdown', onPress, true);
    return () => window.removeEventListener('pointerdown', onPress, true);
  }, [onDisturbed]);

  return {
    begin(event: ReactPointerEvent<HTMLElement>, id: string) {
      if (event.button !== 0 || event.isPrimary === false || card.current) return;
      unfollow.current?.();
      press.current = {
        id,
        pointerId: event.pointerId,
        touch: phone && event.pointerType !== 'mouse',
        x: event.clientX,
        y: event.clientY,
        source: event.currentTarget,
      };
      window.addEventListener('pointermove', onMove, true);
      window.addEventListener('pointerup', onUp, true);
      window.addEventListener('pointercancel', onUp, true);
      window.addEventListener('lostpointercapture', onLost, true);
      window.addEventListener('blur', onBlur);
      window.addEventListener('resize', onDisturbed);
      document.addEventListener('visibilitychange', onDisturbed);
      // Window capture runs ahead of Settings' own Escape, which would close the page under the drag.
      window.addEventListener('keydown', onKey, true);
      unfollow.current = () => {
        window.removeEventListener('pointermove', onMove, true);
        window.removeEventListener('pointerup', onUp, true);
        window.removeEventListener('pointercancel', onUp, true);
        window.removeEventListener('lostpointercapture', onLost, true);
        window.removeEventListener('blur', onBlur);
        window.removeEventListener('resize', onDisturbed);
        document.removeEventListener('visibilitychange', onDisturbed);
        window.removeEventListener('keydown', onKey, true);
      };
    },
    /** The long press of a finger or a pen, as touch-gestures.ts tells it: what claims it keeps the page still and gets no
     *  click at the release. */
    longPress(event: ReactMouseEvent<HTMLElement>) {
      const held = press.current;
      if (!held?.touch || card.current) return;
      if (!lift(held)) return finish(false);
      event.preventDefault();
      event.stopPropagation();
    },
    /** The click a drag's release makes is the drag's; one from the keyboard is not. */
    clickCapture(event: ReactMouseEvent<HTMLElement>) {
      if (!dragged.current || event.detail === 0) return;
      dragged.current = false;
      event.preventDefault();
      event.stopPropagation();
    },
  };
}

type Boxes = (id: string, around?: string) => DOMRect | null;

/** The box of what is drawn in the preview, or of the closest `around` it; null for what is not drawn. */
function drawnIn(root: HTMLElement): Boxes {
  const nodes = new Map<string, HTMLElement>();
  for (const node of root.querySelectorAll<HTMLElement>('[data-zone] [data-studio-id]'))
    nodes.set(node.dataset.studioId ?? '', node);
  return (id, around = '*') => {
    const node = nodes.get(id);
    return node?.getBoundingClientRect().width ? (node.closest(around)?.getBoundingClientRect() ?? null) : null;
  };
}

const middle = (box: DOMRect) => box.left + box.width / 2;

/** Before the first of a capsule whose middle the pointer has not passed. */
function indexAt(capsule: Capsule, x: number, boxOf: Boxes): number {
  const at = capsule.findIndex((id) => {
    const box = boxOf(id);
    return box !== null && middle(box) >= x;
  });
  return at < 0 ? capsule.length : at;
}

interface Aim {
  over: Place | null;
  target: DropTarget | null;
}
const OUT: Aim = { over: null, target: null };

/** What a finger can be at in the island: a capsule, the `at`th of its place, or a place without one. */
interface Spot {
  place: Place;
  box: DOMRect;
  at: number;
  capsule: Capsule | null;
}

/** The one a finger is at without having to hit it. */
function nearestSpot(spots: Spot[], x: number): Spot | undefined {
  const away = ({ box }: Spot) => Math.max(box.left - x, x - box.right, 0);
  return spots.toSorted((a, b) => away(a) - away(b))[0];
}

function aimAtIsland(
  root: HTMLElement,
  start: ComposerLayout,
  id: string,
  x: number,
  row: DOMRect,
  touch: boolean
): Aim {
  const boxOf = drawnIn(root);
  const placeBox = (place: Place) =>
    root.querySelector(`[data-place="${place}"]`)?.getBoundingClientRect() ?? new DOMRect();
  const capsulesOf = (place: Place) => {
    const capsules = capsulesWithout(start, place, id);
    const boxes = capsules.map(
      (capsule) => capsule.map((one) => boxOf(one, '.composer-island-capsule')).find((box) => box !== null) ?? null
    );
    return { capsules, boxes };
  };
  if (touch) {
    const spot = nearestSpot(
      ZONES.island.flatMap((place): Spot[] => {
        const { capsules, boxes } = capsulesOf(place);
        const shown = boxes.flatMap((box, at) => (box ? [{ place, box, at, capsule: capsules[at] }] : []));
        const empty = { place, box: placeBox(place), at: 0, capsule: null };
        return shown.length || !standsAlone(id) ? shown : [empty];
      }),
      x
    );
    if (!spot) return OUT;
    const { place, box, at, capsule } = spot;
    const within = x > box.left + CAPSULE_END && x < box.right - CAPSULE_END;
    if (capsule && (within || !standsAlone(id)))
      return { over: place, target: { place, capsule: at, index: indexAt(capsule, x, boxOf) } };
    return { over: place, target: { place, beside: capsule && middle(box) < x ? at + 1 : at } };
  }
  const beside = (place: Place): Aim => {
    const { capsules, boxes } = capsulesOf(place);
    const at = boxes.findLastIndex((box) => box !== null && middle(box) < x) + 1;
    if (standsAlone(id)) return { over: place, target: { place, beside: at } };
    const capsule = Math.min(at, capsules.length - 1);
    if (capsule < 0) return OUT;
    return { over: place, target: { place, capsule, index: indexAt(capsules[capsule], x, boxOf) } };
  };
  for (const place of ZONES.island) {
    const { capsules, boxes } = capsulesOf(place);
    const capsule = boxes.findIndex((box) => box !== null && box.left <= x && x <= box.right);
    if (capsule >= 0) return { over: place, target: { place, capsule, index: indexAt(capsules[capsule], x, boxOf) } };
    const spot = placeBox(place);
    if (boxes.some(Boolean) && x >= spot.left - REACH.besideCapsules && x <= spot.right + REACH.besideCapsules)
      return beside(place);
  }
  if (x < row.left + row.width * 0.3) return beside('island-start');
  return beside(x > row.right - row.width * 0.3 ? 'island-end' : 'island-mid');
}

/** The row the pointer is at. For a finger the preview is all rows: the nearest one. */
function rowAt(root: HTMLElement, x: number, y: number, touch: boolean): Zone | null {
  const boxOf = (selector: string) => root.querySelector(selector)?.getBoundingClientRect() ?? new DOMRect();
  const rows: Record<Zone, DOMRect> = {
    island: boxOf('[data-zone="island"]'),
    composer: boxOf('[data-studio-field]'),
    below: boxOf('[data-zone="below"]'),
  };
  if (touch) {
    const stage = boxOf('.composer-studio-stage');
    if (y < stage.top || y > stage.bottom + REACH.underLine) return null;
    const away = (zone: Zone) => Math.max(rows[zone].top - y, y - rows[zone].bottom, 0);
    return (Object.keys(rows) as Zone[]).sort((a, b) => away(a) - away(b))[0];
  }
  const within = (box: DOMRect, above: number, below: number) =>
    x >= box.left && x <= box.right && y >= box.top - above && y <= box.bottom + below;
  if (within(rows.island, REACH.aboveIsland, REACH.edge)) return 'island';
  if (within(rows.composer, 0, 0)) return 'composer';
  return within(rows.below, REACH.edge, REACH.underLine) ? 'below' : null;
}

/** Where letting go at the pointer puts `id`, counted in what `start` holds without it. */
function aim(root: HTMLElement, start: ComposerLayout, id: string, x: number, y: number, touch: boolean): Aim {
  const zone = rowAt(root, x, y, touch);
  if (!zone) return OUT;
  const boxOf = (selector: string) => root.querySelector(selector)?.getBoundingClientRect() ?? new DOMRect();
  if (zone === 'island') return aimAtIsland(root, start, id, x, boxOf('[data-zone="island"]'), touch);
  // The side of a row: the middle of what is free between its two places. One that shows nothing may have no box.
  const row = boxOf(`[data-zone="${zone}"]`);
  const [left, right] = ['left', 'right'].map((side) => boxOf(`[data-place="${zone}-${side}"]`));
  const free = (left.width ? left.right : row.left) + (right.width ? right.left : row.right);
  const place: Place = `${zone}-${x < free / 2 ? 'left' : 'right'}`;
  const [capsule] = capsulesWithout(start, place, id);
  if (capsule) return { over: place, target: { place, capsule: 0, index: indexAt(capsule, x, drawnIn(root)) } };
  return standsAlone(id) ? { over: place, target: { place, beside: 0 } } : OUT;
}

export interface HeldElement {
  id: string;
  start: ComposerLayout;
  /** The layout as it would be if let go now. */
  layout: ComposerLayout;
  over: Place | null;
}

const isEmpty = (layout: ComposerLayout, zone: Zone) => ZONES[zone].every((place) => !layout.places[place].length);

/** Dragging the elements in, out and about; the layout changes once, on the drop. */
export function useElementDrag({
  root,
  stand,
  phone,
  layout,
  mark,
  onDrop,
}: {
  root: Root;
  stand: Root;
  phone: boolean;
  layout: ComposerLayout;
  /** Called before each redraw (see `useGlide`). */
  mark(): void;
  onDrop(layout: ComposerLayout, id: string): void;
}) {
  const [held, setHeld] = useState<HeldElement | null>(null);
  const now = useRef<HeldElement | null>(null);
  const waiting = useRef<{ timer: number; aim: Aim } | null>(null);
  const put = (next: HeldElement | null) => {
    mark();
    now.current = next;
    setHeld(next);
  };
  const settle = ({ over, target }: Aim) => {
    const current = now.current;
    if (!current) return;
    const next = moveItem(current.start, current.id, target);
    if (over !== current.over || JSON.stringify(next.places) !== JSON.stringify(current.layout.places))
      put({ ...current, over, layout: next });
  };
  const stopWaiting = () => {
    window.clearTimeout(waiting.current?.timer);
    waiting.current = null;
  };
  const hold = useHold(root, stand, phone, {
    lift: (id) => put({ id, start: layout, layout, over: placeOf(layout, id) }),
    move(x, y, touch) {
      const current = now.current;
      if (!current || !root.current) return;
      stopWaiting();
      const next = aim(root.current, current.start, current.id, x, y, touch);
      if (!next.over?.startsWith('composer') || !isEmpty(current.layout, 'composer')) return settle(next);
      if (current.over !== next.over) put({ ...current, over: next.over });
      const timer = window.setTimeout(() => {
        waiting.current = null;
        settle(next);
      }, DWELL_MS);
      waiting.current = { timer, aim: next };
    },
    end(dropped) {
      const current = now.current;
      const last = waiting.current?.aim;
      stopWaiting();
      put(null);
      if (!dropped || !current) return;
      onDrop(last ? moveItem(current.start, current.id, last.target) : current.layout, current.id);
    },
  });
  return { held, ...hold };
}

export interface HeldRank {
  id: string;
  zone: Zone;
  start: ComposerLayout;
  layout: ComposerLayout;
}

/** Dragging an element to another turn in its zone's order of hiding, over lines that wrap. */
export function useRankDrag({
  root,
  stand,
  phone,
  layout,
  isListed,
  mark,
  onDrop,
}: {
  root: Root;
  stand: Root;
  phone: boolean;
  layout: ComposerLayout;
  /** Whether the page lists an element of the zone; the others take no turn. */
  isListed(id: string): boolean;
  mark(): void;
  onDrop(layout: ComposerLayout): void;
}) {
  const [held, setHeld] = useState<HeldRank | null>(null);
  const now = useRef<HeldRank | null>(null);
  const put = (next: HeldRank | null) => {
    mark();
    now.current = next;
    setHeld(next);
  };
  const indexUnder = (zone: Zone, id: string, x: number, y: number) => {
    const row = root.current?.querySelector(`[data-studio-ranks="${zone}"]`);
    const chips = [...(row?.querySelectorAll<HTMLElement>('[data-studio-rank]') ?? [])];
    const box = row?.getBoundingClientRect();
    if (!box) return 0;
    const level = Math.min(box.bottom - 1, Math.max(box.top + 1, y));
    return chips.filter((chip) => {
      if (chip.dataset.studioRank === id) return false;
      const at = chip.getBoundingClientRect();
      return at.bottom + REACH.edge < level || (at.top - REACH.edge <= level && middle(at) < x);
    }).length;
  };
  const hold = useHold(root, stand, phone, {
    lift(id) {
      const zone = (Object.keys(ZONES) as Zone[]).find((one) => hidingOrder(layout, one).includes(id));
      if (zone) put({ id, zone, start: layout, layout });
    },
    move(x, y) {
      const current = now.current;
      if (!current) return;
      const index = indexUnder(current.zone, current.id, x, y);
      if (hidingOrder(current.layout, current.zone).filter(isListed).indexOf(current.id) === index) return;
      put({ ...current, layout: giveTurn(current.start, current.zone, current.id, index, isListed) });
    },
    end(dropped) {
      const current = now.current;
      put(null);
      if (dropped && current) onDrop(current.layout);
    },
  });
  return { held, ...hold };
}

type Shape = { items: Map<string, DOMRect>; capsules: Map<string, number>; field: number };
const CAPSULES = '[data-place] > .composer-island-capsule';

function shapeOf(root: HTMLElement): Shape {
  const items = new Map<string, DOMRect>();
  for (const node of root.querySelectorAll<HTMLElement>('[data-studio-id], [data-studio-rank]')) {
    const box = node.getBoundingClientRect();
    if (box.width) items.set(node.dataset.studioId ?? `rank ${node.dataset.studioRank}`, box);
  }
  const capsules = new Map<string, number>();
  for (const node of root.querySelectorAll<HTMLElement>(CAPSULES))
    capsules.set(capsuleName(node), node.getBoundingClientRect().width);
  return { items, capsules, field: root.querySelector('[data-studio-field]')?.getBoundingClientRect().height ?? 0 };
}

/** A capsule is the same one while its place holds as many. */
function capsuleName(node: HTMLElement): string {
  const all = [...(node.parentElement?.children ?? [])];
  return `${node.parentElement?.dataset.place} ${all.indexOf(node)} of ${all.length}`;
}

function play(root: HTMLElement, before: Shape, zoom: number) {
  if (window.matchMedia?.('(prefers-reduced-motion: reduce)').matches) return;
  const zoomOf = (node: Element) => (node.closest('[data-studio-dock], .composer-studio-chips') ? zoom : 1);
  const field = root.querySelector<HTMLElement>('[data-studio-field]');
  const nodes = root.querySelectorAll<HTMLElement>('[data-studio-id], [data-studio-rank]');
  const capsules = root.querySelectorAll<HTMLElement>(CAPSULES);
  if (!field?.animate) return;
  for (const node of [field, ...nodes, ...capsules])
    for (const run of node.getAnimations()) if (run.id === GLIDE) run.cancel();
  const after = shapeOf(root);
  // First, so that what stands above the field is measured where the field still is.
  if (before.field && Math.abs(before.field - after.field) > 0.5)
    field.animate([{ height: `${before.field / zoom}px` }, { height: `${after.field / zoom}px` }], GLIDE_TIMING);
  for (const node of nodes) {
    const was = before.items.get(node.dataset.studioId ?? `rank ${node.dataset.studioRank}`);
    if (!was) continue;
    const is = node.getBoundingClientRect();
    const [x, y] = [(was.left - is.left) / zoomOf(node), (was.top - is.top) / zoomOf(node)];
    if (Math.abs(x) + Math.abs(y) > 0.5)
      node.animate([{ transform: `translate(${x}px, ${y}px)` }, { transform: 'none' }], GLIDE_TIMING);
  }
  // A capsule grows with what enters it.
  for (const node of capsules) {
    const was = before.capsules.get(capsuleName(node));
    const grown = was ? ((after.capsules.get(capsuleName(node)) ?? 0) - was) / zoom : 0;
    if (grown > 0.5)
      node.animate(
        [{ clipPath: `inset(-30px ${grown / 2}px round 17px)` }, { clipPath: 'inset(-30px 0 round 17px)' }],
        GLIDE_TIMING
      );
  }
}

/** Lets everything move from where it stood to where a change puts it. The returned `mark` is called before the change. */
export function useGlide(root: Root, zoom: number): () => void {
  const before = useRef<Shape | null>(null);
  useLayoutEffect(() => {
    const from = before.current;
    before.current = null;
    // After the redraw that the zones' fitting makes of this one, before either is painted.
    if (from) queueMicrotask(() => root.current && play(root.current, from, zoom));
  });
  return useStableCallback(() => {
    before.current ??= root.current ? shapeOf(root.current) : null;
  });
}

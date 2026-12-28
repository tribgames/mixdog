// An item of the activity rail held by its button or by its row in More. On the PC it is a drag of the system's, for an
// icon can also go among the side panels (side-view-drag.ts); on a phone a long press lifts it, so that a tap and a swipe
// stay what they are. Both aim and land by the same rules (activity-rail-places.ts).
import {
  type DragEvent as ReactDragEvent,
  type HTMLAttributes,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
  type RefObject,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';
import { flushSync } from 'react-dom';
import type { ActivityRailItemId } from '../shared/activity-rail-layout';
import {
  aimAtRail,
  RAIL_CELL,
  type RailItems,
  type RailPlace,
  type RailSection,
  railItemsWithout,
  railPlaceOf,
  samePlace,
} from './activity-rail-places';
import { currentLift, liftItem, liftNativeDrag, TALLEST_CARD_PX } from './drag-lift';
import { t } from './i18n';
import { TOUCH_SLOP_PX } from './remote-touch-gestures';
import { holdSideView, type ReturningSideView, useSideViewReturn } from './side-view-drag';
import { useStableCallback } from './use-stable-callback';
import type { WorkbenchSideViewId } from './workbench-side-view-model';

const RAIL_MIME = 'application/x-mixdog-activity-rail';
/** This near to the rail a held item still counts as over it. */
const REACH = 64;
/** This near to the rail's top or bottom a held item scrolls a phone's rail. */
const SCROLL_EDGE = 28;
const SCROLL_STEP = 9;
const MOUSE_SLOP_PX = 4;

export interface RailDrag {
  id: string;
  /** Where it stands; null while it is hidden. */
  home: RailPlace | null;
  gap: RailPlace | null;
  /** `more`: letting go hides it. `away`: letting go changes nothing. */
  over: 'rail' | 'more' | 'away';
  /** Held by its title in a side panel, over the rail: letting go puts it back at `gap`, or in More, wherever the pointer
   *  is. */
  returns?: true;
}

type Hold = Omit<RailDrag, 'id' | 'over' | 'returns'> & {
  id: ActivityRailItemId;
  over: RailDrag['over'] | null;
  source: HTMLElement;
  /** More, where it was taken from there. */
  menu: Element | null;
  x: number;
  y: number;
  /** How far down the card the pointer holds it. */
  grip: number;
  height: number;
  /** A side panel takes the drop, or the pointer has left the window. */
  elsewhere: boolean;
};

type Press = {
  id: ActivityRailItemId;
  source: HTMLElement;
  pointerId: number;
  touch: boolean;
  x: number;
  y: number;
};

const contains = (box: DOMRect, x: number, y: number, reach = 0) =>
  x >= box.left - reach && x <= box.right + reach && y >= box.top - reach && y <= box.bottom + reach;

const takes = ({ over, gap, home }: Hold): boolean =>
  over === 'more' ? home !== null : over === 'rail' && !samePlace(gap, home);

/** The page and the drawer stay where they are under a finger that holds something. */
const stayStill = (event: TouchEvent) => {
  if (event.cancelable) event.preventDefault();
  event.stopPropagation();
};

export function useRailDrag({
  rail,
  phone,
  items,
  heightOf,
  lowerTail,
  allows,
  nameOf,
  mark,
  onTake,
  onMove,
  onHide,
  returnPlace,
}: {
  rail: RefObject<HTMLElement | null>;
  phone: boolean;
  items: RailItems;
  heightOf(id: ActivityRailItemId): number;
  /** What stands under the last item of the lower section once the held one is out of it. */
  lowerTail(held: ActivityRailItemId): number;
  allows(id: ActivityRailItemId, to: RailSection | 'more'): boolean;
  nameOf(id: ActivityRailItemId): string;
  /** Called before each change of the rail (activity-rail-motion.ts). */
  mark(): void;
  onTake(id: ActivityRailItemId): void;
  onMove(id: ActivityRailItemId, place: RailPlace): void;
  onHide(id: ActivityRailItemId): void;
  /** Where a view taken out of a side panel comes back to; null for one the rail does not list. */
  returnPlace(view: WorkbenchSideViewId): RailPlace | 'more' | null;
}) {
  const [drag, setDrag] = useState<RailDrag | null>(null);
  /** The item the card is on its way to. */
  const [landing, setLanding] = useState<ActivityRailItemId | null>(null);
  const held = useRef<Hold | null>(null);
  const press = useRef<Press | null>(null);
  const following = useRef<AbortController | null>(null);
  const frame = useRef(0);
  // The last press became a drag: the click its release makes is the drag's.
  const dragged = useRef(false);

  const inRail = (selector: string) => rail.current?.querySelector<HTMLElement>(selector) ?? null;
  const unfollow = () => {
    following.current?.abort();
    following.current = null;
    cancelAnimationFrame(frame.current);
  };
  const cancel = useStableCallback(() => {
    unfollow();
    press.current = null;
    if (held.current) currentLift()?.end();
    held.current = null;
  });
  // A side panel took the item, another device hides it, or More closes over its row. A touch on an element out of the
  // document is heard by that element alone: nothing would end the drag.
  useLayoutEffect(() => {
    const hold = held.current;
    const source = hold?.source ?? press.current?.source;
    if (!source || (source.isConnected && !(hold?.home && !railPlaceOf(items, hold.id)))) return;
    cancel();
    if (drag) mark();
    setDrag(null);
  });
  useEffect(() => cancel, [cancel]);
  /** For the listeners of one press or drag. */
  const follow = () => {
    unfollow();
    following.current = new window.AbortController();
    return { capture: true, signal: following.current.signal };
  };

  const placeUnder = (hold: Hold): RailPlace | 'more' | null => {
    const box = rail.current?.getBoundingClientRect();
    const upper = inRail('[data-rail-section="upper"]')?.getBoundingClientRect();
    const lower = inRail('[data-rail-section="lower"]');
    if (!box || !upper || !lower || hold.elsewhere || !contains(box, hold.x, hold.y, REACH)) return null;
    if (hold.menu && contains(hold.menu.getBoundingClientRect(), hold.x, hold.y)) return null;
    const lowerBox = lower.getBoundingClientRect();
    const place = aimAtRail({
      rest: railItemsWithout(items, hold.id),
      gap: hold.gap,
      gapHeight: hold.id === 'usage' ? heightOf(hold.id) : RAIL_CELL,
      heightOf,
      upperTop: upper.top,
      lowerTop: lowerBox.top,
      lowerEnd: lowerBox.bottom + lower.scrollHeight - lower.clientHeight - lower.scrollTop - lowerTail(hold.id),
      card: { top: hold.y - hold.grip, height: hold.height },
      y: hold.y,
    });
    return allows(hold.id, place === 'more' ? place : place.section) ? place : null;
  };
  const aim = useStableCallback(() => {
    const hold = held.current;
    if (!hold) return;
    const place = placeUnder(hold);
    let over: RailDrag['over'] = 'away';
    let gap = hold.home;
    if (place === 'more') {
      over = 'more';
      gap = hold.gap;
    } else if (place) {
      over = 'rail';
      gap = place;
    }
    const moves = !samePlace(gap, hold.gap);
    if (over === hold.over && !moves) return;
    if (moves) mark();
    hold.over = over;
    hold.gap = gap;
    const name = nameOf(hold.id);
    currentLift()?.name(over === 'more' && hold.home ? t('Hide {{name}}', { name }) : name);
    setDrag({ id: hold.id, home: hold.home, gap, over });
  });

  const finish = useStableCallback((dropped: boolean) => {
    unfollow();
    press.current = null;
    const hold = held.current;
    held.current = null;
    if (!hold) return;
    const { id, home, gap, over } = hold;
    const changes = dropped && takes(hold);
    const hides = changes && over === 'more';
    const stands = !hides && (changes || home !== null);
    // Gone already where a side panel took the drop.
    const card = currentLift();
    mark();
    flushSync(() => {
      setDrag(null);
      if (card && stands) setLanding(id);
      if (hides) onHide(id);
      else if (changes && gap) onMove(id, gap);
    });
    if (!card) return;
    // What stands nowhere on the rail goes back to its row in More.
    const spot =
      (hides ? inRail('[data-rail-key="more"]') : stands && inRail(`[data-rail-key="${id}"]`)) || hold.source;
    const { left, top } = spot.getBoundingClientRect();
    card.land({ left, top: hides ? top + (RAIL_CELL - hold.height) / 2 : top, gone: !stands }, () => setLanding(null));
  });

  const returning = useRef<RailDrag | null>(null);
  const showReturn = useStableCallback((view: ReturningSideView | null) => {
    // The stray (0, 0) of dragStart's onOver.
    if (view && !view.x && !view.y) return;
    const box = rail.current?.getBoundingClientRect();
    const place = view && box && contains(box, view.x, view.y, REACH) ? returnPlace(view.id) : null;
    const gap = place === 'more' ? null : place;
    const now = returning.current;
    if (place ? now?.id === view?.id && samePlace(gap, now?.gap ?? null) : !now) return;
    mark();
    returning.current =
      view && place ? { id: view.id, home: null, gap, over: gap ? 'rail' : 'more', returns: true } : null;
    setDrag(returning.current);
  });
  useSideViewReturn(showReturn);
  useLayoutEffect(() => {
    // Its place can be scrolled out of sight in a short window: the pointer does not choose it.
    if (!drag?.returns) return;
    const mark = rail.current?.querySelector(drag.gap ? '.rail-gap' : '[data-rail-key="more"]');
    mark?.scrollIntoView?.({ block: 'nearest' });
  }, [drag, rail]);

  /** Takes hold of `id` and returns what its card pictures; the rail changes with the first `aim`. */
  const take = useStableCallback((source: HTMLElement, id: ActivityRailItemId, x: number, y: number) => {
    const menu = source.closest('[role="menu"]');
    const box = source.getBoundingClientRect();
    const home = railPlaceOf(items, id);
    const height = menu ? RAIL_CELL : Math.min(box.height, TALLEST_CARD_PX);
    const hold: Hold = {
      id,
      home,
      gap: home,
      over: null,
      source,
      menu,
      x,
      y,
      grip: menu ? RAIL_CELL / 2 : Math.min(y - box.top, height),
      height,
      elsewhere: false,
    };
    held.current = hold;
    onTake(id);
    const tile = menu && inRail(`[data-rail-tile="${id}"]`);
    if (!tile) return { hold, picture: source };
    tile.style.left = `${x}px`;
    tile.style.top = `${y}px`;
    return { hold, picture: tile };
  });

  const dragStart = (event: ReactDragEvent<HTMLElement>, id: ActivityRailItemId, view?: WorkbenchSideViewId) => {
    const { nativeEvent, currentTarget: source } = event;
    const { hold, picture } = take(source, id, nativeEvent.clientX, nativeEvent.clientY);
    const options = follow();
    const onDrop = (drop: DragEvent) => {
      if (!takes(hold)) return;
      drop.preventDefault();
      drop.stopPropagation();
      finish(true);
    };
    const onEnd = () => finish(false);
    // Before the card's own listeners, which take it away.
    window.addEventListener('drop', onDrop, options);
    window.addEventListener('dragend', onEnd, options);
    // A source taken out of the document mid-drag hears its dragend where the window does not.
    source.addEventListener('dragend', onEnd, options);
    if (view) holdSideView(nativeEvent, { id: view, by: 'icon', picture, source, signal: options.signal });
    else {
      if (nativeEvent.dataTransfer) {
        nativeEvent.dataTransfer.effectAllowed = 'move';
        nativeEvent.dataTransfer.setData(RAIL_MIME, id);
      }
      liftNativeDrag(nativeEvent, picture);
    }
    const onOver = (over: DragEvent) => {
      // Chromium sends a stray (0, 0) while crossing nested targets.
      if (!over.clientX && !over.clientY) return;
      Object.assign(hold, { x: over.clientX, y: over.clientY, elsewhere: over.defaultPrevented });
      aim();
      if (!takes(hold)) return;
      over.preventDefault();
      over.stopPropagation();
      if (over.dataTransfer) over.dataTransfer.dropEffect = 'move';
    };
    // The gap moves other cells under a resting pointer: let go before the next dragover, the drop would be refused.
    const onEnter = (enter: DragEvent) => {
      if (takes(hold)) enter.preventDefault();
    };
    const onLeave = (left: DragEvent) => {
      if (left.relatedTarget) return;
      hold.elsewhere = true;
      aim();
    };
    // After the side panels' own: what they claim is not the rail's.
    window.addEventListener('dragover', onOver, options);
    window.addEventListener('dragenter', onEnter, options);
    window.addEventListener('dragleave', onLeave, options);
  };

  const scrollAtEdge = () => {
    const hold = held.current;
    const element = rail.current;
    if (!hold || !element) return;
    const box = element.getBoundingClientRect();
    const was = element.scrollTop;
    if (contains(box, hold.x, hold.y, REACH)) {
      const above = box.top + SCROLL_EDGE - hold.y;
      const below = hold.y - box.bottom + SCROLL_EDGE;
      if (above > 0) element.scrollTop -= Math.min(SCROLL_STEP, above / 3);
      else if (below > 0) element.scrollTop += Math.min(SCROLL_STEP, below / 3);
    }
    if (element.scrollTop !== was) aim();
    frame.current = requestAnimationFrame(scrollAtEdge);
  };
  /** The held item; null when the pointer is gone and cannot be captured: its press is over. */
  const lift = (pressed: Press): Hold | null => {
    try {
      pressed.source.setPointerCapture(pressed.pointerId);
    } catch {
      finish(false);
      return null;
    }
    dragged.current = true;
    window.getSelection()?.removeAllRanges();
    const { hold, picture } = take(pressed.source, pressed.id, pressed.x, pressed.y);
    liftItem(picture, { clientX: pressed.x, clientY: pressed.y });
    aim();
    frame.current = requestAnimationFrame(scrollAtEdge);
    return hold;
  };
  const pointerDown = (event: ReactPointerEvent<HTMLElement>, id: ActivityRailItemId) => {
    if (event.button !== 0 || event.isPrimary === false || held.current) return;
    const { pointerId, pointerType, clientX: x, clientY: y, currentTarget: source } = event;
    dragged.current = false;
    const pressed: Press = { id, source, pointerId, touch: pointerType !== 'mouse', x, y };
    press.current = pressed;
    const options = follow();
    const onMove = (move: PointerEvent) => {
      if (move.pointerId !== pointerId) return;
      const { clientX, clientY } = move;
      let hold = held.current;
      if (!hold) {
        const gone = Math.hypot(clientX - x, clientY - y);
        if (pressed.touch && gone > TOUCH_SLOP_PX) finish(false);
        if (pressed.touch || gone <= MOUSE_SLOP_PX) return;
        hold = lift(pressed);
        if (!hold) return;
      }
      Object.assign(hold, { x: clientX, y: clientY });
      currentLift()?.move(clientX, clientY);
      aim();
    };
    const onEnd = (end: PointerEvent) => {
      if (end.pointerId === pointerId) finish(end.type === 'pointerup');
    };
    const onKey = (key: KeyboardEvent) => {
      if (key.key !== 'Escape' || !held.current) return;
      key.preventDefault();
      key.stopPropagation();
      finish(false);
    };
    window.addEventListener('pointermove', onMove, options);
    window.addEventListener('pointerup', onEnd, options);
    window.addEventListener('pointercancel', onEnd, options);
    // Not captured: every element's own loss of the focus passes there too.
    window.addEventListener('blur', () => finish(false), { signal: options.signal });
    window.addEventListener('keydown', onKey, options);
  };
  /** The app's long press (touch-gestures.ts): claimed, it gets no click at the release. */
  const longPress = (event: ReactMouseEvent<HTMLElement>) => {
    const pressed = press.current;
    if (!pressed?.touch) return;
    if (!held.current) {
      if (!lift(pressed)) return;
      // Not before: with a listener that may stop the scroll the page waits for every touch.
      window.addEventListener('touchmove', stayStill, {
        capture: true,
        passive: false,
        signal: following.current?.signal,
      });
    }
    event.preventDefault();
    event.stopPropagation();
  };
  const clickCapture = (event: ReactMouseEvent<HTMLElement>) => {
    if (!dragged.current || event.detail === 0) return;
    dragged.current = false;
    event.preventDefault();
    event.stopPropagation();
  };

  /** What an item is picked up by. */
  const handleProps = (id: ActivityRailItemId, view?: WorkbenchSideViewId): RailHandleProps =>
    phone
      ? {
          'data-drag-handle': 'hold',
          onPointerDown: (event) => pointerDown(event, id),
          onContextMenu: longPress,
          onClickCapture: clickCapture,
        }
      : { 'data-drag-handle': '', draggable: true, onDragStart: (event) => dragStart(event, id, view) };
  return { drag, landing, handleProps };
}

export type RailHandleProps = Pick<
  HTMLAttributes<HTMLElement>,
  'draggable' | 'onDragStart' | 'onPointerDown' | 'onContextMenu' | 'onClickCapture'
> & { 'data-drag-handle': string };

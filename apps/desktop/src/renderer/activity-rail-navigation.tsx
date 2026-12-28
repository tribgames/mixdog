import { MoreHorizontal, RotateCcw } from 'lucide-react';
import {
  type ComponentPropsWithoutRef,
  Fragment,
  type KeyboardEvent,
  type ReactNode,
  type RefObject,
  useCallback,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';
import { flushSync } from 'react-dom';
import {
  type ActivityRailItemId,
  type ActivityRailLayout,
  DEFAULT_ACTIVITY_RAIL_LAYOUT,
} from '../shared/activity-rail-layout';
import { ACTIVITY_RAIL_PIN_IDS } from '../shared/activity-rail-pins';
import { RAIL_GAP_KEY, useRailGlide } from './activity-rail-motion';
import {
  hideRailItem,
  isRailItem,
  moveRailItem,
  RAIL_CELL,
  type RailItems,
  railItems,
  type RailPlace,
  type RailSection,
  railItemsWithout,
  railPlaceOf,
  railStep,
  samePlace,
  showRailItem,
} from './activity-rail-places';
import { phoneSafeInsets } from './anchored-panel';
import { t } from './i18n';
import { usePhoneSurfaceMarked } from './mobile-surface';
import { ScmContextMenu, type ScmContextMenuItem } from './ScmContextMenu';
import { isSideViewAttached } from './side-view-groups';
import { standsWithAnother, useSideViewArrangement } from './side-view-title';
import type { useActivityRailLayout } from './use-activity-rail-layout';
import { useRailDrag } from './use-activity-rail-drag';
import type { WorkbenchSideViewId } from './workbench-side-view-model';

/** The menu's distance from the window's edges. */
const MENU_EDGE = 8;

/** What the rail and More show of one destination. */
export interface RailItem {
  /** One of the layout's ids; any other (a server window's Ports) has no place on the rail and stands in More alone. */
  id: string;
  label: string;
  icon(size: number): ReactNode;
  /** What its button shows instead of the icon. */
  face?: ReactNode;
  active: boolean;
  /** The button's own attributes, beside those every item has. */
  button?: ComponentPropsWithoutRef<'button'> & { [data: `data-${string}`]: string | undefined };
  /** Cells of its own over and under the button. */
  above?: ReactNode;
  below?: ReactNode;
  /** The side view it is, which can also stand among the side panels'. */
  view?: WorkbenchSideViewId;
  onSelect(): void;
  onPrefetch?(): void;
  /** It is picked up, or hidden. */
  onTake?(): void;
}

const isDefault = ({ upper, lower, hidden }: ActivityRailLayout) =>
  [upper, lower, hidden].join('|') ===
  [DEFAULT_ACTIVITY_RAIL_LAYOUT.upper, DEFAULT_ACTIVITY_RAIL_LAYOUT.lower, DEFAULT_ACTIVITY_RAIL_LAYOUT.hidden].join(
    '|'
  );

const isPin = (id: string) => (ACTIVITY_RAIL_PIN_IDS as readonly string[]).includes(id);

/** The rail's two sections with More at the end of the upper one, and what changes them: a drag, the keys and More's
 *  pins. */
export function ActivityRailNavigation({
  rail,
  room,
  destinations,
  items,
  layout: { layout, saveLayout, resetLayout, movesAll },
  usageHeight,
  news,
  update,
}: {
  rail: RefObject<HTMLElement | null>;
  /** The rail's height without what stands over the upper section. */
  room: number;
  /** Everything offered here, in the order More lists it. */
  destinations: readonly RailItem[];
  /** Those on the rail: neither hidden, nor in the side panel, nor under another view. */
  items: RailItems;
  layout: ReturnType<typeof useActivityRailLayout>;
  usageHeight: number;
  /** A cell over the lower section. */
  news: ReactNode;
  /** A cell directly over Settings, at the rail's bottom while Settings is elsewhere. */
  update: ReactNode;
}) {
  const phone = usePhoneSurfaceMarked();
  const [point, setPoint] = useState<{ x: number; y: number; flipY: number } | null>(null);
  const [said, setSaid] = useState('');
  const moreRef = useRef<HTMLButtonElement>(null);
  const returnFocus = useRef<HTMLElement | null>(null);
  const close = useCallback(() => setPoint(null), []);
  const mark = useRailGlide(rail);
  const byId = new Map(destinations.map((item) => [item.id, item]));
  const nameOf = (id: string) => byId.get(id)?.label ?? '';
  const buttonOf = (id: string) => rail.current?.querySelector<HTMLElement>(`[data-rail-key="${id}"]`);
  // An icon among the side panels is another arrangement: an older host's rail lets it go there too.
  const arrangement = useSideViewArrangement();

  /** The item with the focus. React tells no blur of a button it takes out of the document. */
  const focused = useRef<{ id: string; button: HTMLElement } | null>(null);
  useLayoutEffect(() => {
    if (!focused.current || focused.current.button.isConnected) return;
    const { id } = focused.current;
    focused.current = null;
    if (document.activeElement === document.body) (buttonOf(id) ?? moreRef.current)?.focus({ preventScroll: true });
  });

  /** Where `next` has `id` once no other view stands with it; null while it is hidden or has no place on the rail. */
  const placeIn = (next: ActivityRailLayout, id: string) => {
    const offered = destinations.filter((item) => item.id === id || !standsWithAnother(arrangement, item.view));
    return railPlaceOf(railItems(next, new Set(offered.map((item) => item.id))), id);
  };
  /** An item put on the rail leaves the side panel, or the view it stands under. */
  const change = (next: ActivityRailLayout, id: ActivityRailItemId) => {
    const view = byId.get(id)?.view;
    const returns = standsWithAnother(arrangement, view);
    const place = placeIn(next, id);
    const words = { name: nameOf(id), index: (place?.index ?? 0) + 1 };
    let said = t('{{name}}, hidden', words);
    if (place?.section === 'upper') said = t('{{name}}, number {{index}} at the top', words);
    if (place?.section === 'lower') said = t('{{name}}, number {{index}} at the bottom', words);
    mark();
    flushSync(() => {
      if (next !== layout) saveLayout(next);
      if (view && returns) arrangement?.takeOut(view);
      setSaid(said);
    });
  };
  const move = (id: ActivityRailItemId, place: RailPlace) => change(moveRailItem(layout, items, id, place), id);
  const hide = (id: ActivityRailItemId) => {
    byId.get(id)?.onTake?.();
    change(hideRailItem(layout, id), id);
  };
  const show = (id: ActivityRailItemId) => change(showRailItem(layout, id), id);

  const updateHeight = update ? RAIL_CELL : 0;
  const settingsBelow = (held?: string) => held !== 'settings' && items.lower.includes('settings');
  const heightOf = (id: ActivityRailItemId) => {
    if (id === 'usage') return usageHeight;
    return id === 'settings' && settingsBelow() ? RAIL_CELL + updateHeight : RAIL_CELL;
  };
  const canMove = (id: string): id is ActivityRailItemId => isRailItem(layout, id) && (movesAll || isPin(id));
  const { drag, landing, handleProps } = useRailDrag({
    rail,
    phone,
    items,
    heightOf,
    lowerTail: (held) => (settingsBelow(held) ? 0 : updateHeight),
    allows: (id, to) => canMove(id) && (to === 'more' ? id !== 'settings' : movesAll || to === 'upper'),
    nameOf,
    mark,
    onTake: (id) => byId.get(id)?.onTake?.(),
    onMove: move,
    onHide: hide,
    returnPlace: (view) => (byId.has(view) ? (placeIn(layout, view) ?? 'more') : null),
  });

  const stepOf = (id: ActivityRailItemId, down: boolean): RailPlace | null => {
    const place = railStep(items, id, down);
    return place && (movesAll || place.section === 'upper') ? place : null;
  };
  const onKeyDown = (event: KeyboardEvent<HTMLElement>, id: ActivityRailItemId, inMenu = false) => {
    if (event.altKey && (event.key === 'ArrowUp' || event.key === 'ArrowDown')) {
      event.preventDefault();
      // More's own arrows go from row to row.
      event.stopPropagation();
      const place = stepOf(id, event.key === 'ArrowDown');
      if (!place) return;
      move(id, place);
      const button = buttonOf(id);
      button?.focus();
      if (inMenu) {
        returnFocus.current = button ?? null;
        close();
      }
      return;
    }
    if (inMenu || id === 'settings' || event.altKey || event.ctrlKey || event.metaKey) return;
    if (event.key !== 'Delete' && event.key !== 'Backspace') return;
    event.preventDefault();
    hide(id);
  };

  const keyshortcuts = (id: ActivityRailItemId, inMenu = false) =>
    [stepOf(id, false) && 'Alt+ArrowUp', stepOf(id, true) && 'Alt+ArrowDown', !inMenu && id !== 'settings' && 'Delete']
      .filter(Boolean)
      .join(' ') || undefined;
  const cell = (id: ActivityRailItemId) => {
    const item = byId.get(id);
    if (!item) return null;
    const { button = {}, active } = item;
    const movable = canMove(id);
    const handle = movable || (item.view && arrangement) ? handleProps(id, item.view) : undefined;
    const held = drag?.id === id;
    return (
      <Fragment key={id}>
        {!held && item.above}
        <button
          type="button"
          aria-label={item.label}
          aria-current={active ? 'page' : undefined}
          aria-keyshortcuts={movable ? keyshortcuts(id) : undefined}
          data-tooltip={held ? '' : item.label}
          {...handle}
          {...button}
          className={`${active ? 'active selected' : ''} ${button.className ?? ''}`.trim()}
          data-rail-key={id}
          data-held={held ? '' : undefined}
          data-landing={landing === id ? '' : undefined}
          onPointerEnter={(event) => {
            item.onPrefetch?.();
            button.onPointerEnter?.(event);
          }}
          onFocus={(event) => {
            focused.current = { id, button: event.currentTarget };
            item.onPrefetch?.();
            button.onFocus?.(event);
          }}
          onBlur={(event) => {
            focused.current = null;
            button.onBlur?.(event);
          }}
          onPointerDown={(event) => {
            if (event.button === 0) item.onPrefetch?.();
            button.onPointerDown?.(event);
            handle?.onPointerDown?.(event);
          }}
          onContextMenu={(event) => {
            button.onContextMenu?.(event);
            handle?.onContextMenu?.(event);
          }}
          onKeyDown={(event) => {
            button.onKeyDown?.(event);
            if (movable && !event.defaultPrevented) onKeyDown(event, id);
          }}
          onClick={item.onSelect}
        >
          {item.face ?? item.icon(24)}
        </button>
        {!held && item.below}
      </Fragment>
    );
  };
  const gapHeight = drag?.id === 'usage' ? usageHeight : RAIL_CELL;
  const gap = drag?.gap && (
    <div
      // Another element at each place: a held button must not be moved in the document, which would end its drag.
      key={`${RAIL_GAP_KEY}-${drag.gap.section}-${drag.gap.index}`}
      className="rail-gap"
      data-rail-key={RAIL_GAP_KEY}
      data-line={drag.over === 'rail' && !samePlace(drag.gap, drag.home) ? '' : undefined}
      data-returns={drag.returns && ''}
      data-idle={drag.over === 'more' ? '' : undefined}
      style={{ height: gapHeight }}
    />
  );
  const cells = (section: RailSection) => {
    const at = drag?.gap?.section === section ? drag.gap.index : -1;
    const nodes: ReactNode[] = [];
    let index = 0;
    for (const id of items[section]) {
      if (drag?.id !== id) {
        if (index === at) nodes.push(gap);
        if (id === 'settings' && section === 'lower') nodes.push(<Fragment key="update">{update}</Fragment>);
        index += 1;
      }
      nodes.push(cell(id));
    }
    if (index === at) nodes.push(gap);
    if (section === 'lower' && !settingsBelow(drag?.id)) nodes.push(<Fragment key="update">{update}</Fragment>);
    return nodes;
  };

  const rest = drag ? railItemsWithout(items, drag.id) : items;
  const taken =
    [...rest.upper, ...rest.lower].reduce((total, id) => total + heightOf(id), 0) +
    (drag?.gap ? gapHeight : 0) +
    (settingsBelow(drag?.id) ? 0 : updateHeight) +
    (news ? RAIL_CELL : 0) +
    RAIL_CELL;
  // A phone's rail scrolls as a whole.
  const short = !phone && taken > room ? '' : undefined;
  // More is lit for what the left shows with no icon here, not for what the side panel shows or what stands under another.
  const activeInMenu = destinations.some(
    ({ id, active, view }) =>
      active && !railPlaceOf(items, id) && !(view && arrangement && isSideViewAttached(arrangement.layout, view))
  );

  const menuItem = (item: RailItem): ScmContextMenuItem => {
    const { id } = item;
    const base = {
      id,
      label: item.label,
      icon: item.icon(16),
      active: item.active,
      onSelect: item.onSelect,
      onPrefetch: item.onPrefetch,
    };
    if (!canMove(id)) return base;
    const onRail = railPlaceOf(items, id) !== null;
    return {
      ...base,
      held: drag?.id === id,
      handle: {
        // Without its view: under the menu a side panel would take the drop.
        ...handleProps(id),
        'aria-keyshortcuts': keyshortcuts(id, true),
        onKeyDown: (event) => onKeyDown(event, id, true),
      },
      pinned: onRail,
      onTogglePin: id === 'settings' ? undefined : () => (onRail ? hide(id) : show(id)),
    };
  };
  return (
    <>
      <nav className="sidebar-primary-nav" aria-label={t('Sidebar')} data-short={short}>
        <div className="workbench-side-icon-bar is-vertical activity-rail-navigation" data-rail-section="upper">
          {cells('upper')}
          <button
            type="button"
            ref={moreRef}
            className={point || activeInMenu ? 'active selected' : ''}
            data-activity-more
            data-rail-key="more"
            data-drop-position={drag?.over === 'more' && (drag.home || drag.returns) ? 'inside' : undefined}
            data-refuses={drag?.id === 'settings' ? '' : undefined}
            aria-label={t('More')}
            aria-haspopup="menu"
            aria-expanded={point !== null}
            aria-current={activeInMenu ? 'page' : undefined}
            data-tooltip={t('More')}
            onClick={(event) => {
              const bounds = event.currentTarget.getBoundingClientRect();
              const lowest = window.innerHeight - MENU_EDGE - phoneSafeInsets().bottom;
              returnFocus.current = null;
              setPoint((current) => (current ? null : { x: bounds.right + 5, y: bounds.top, flipY: lowest }));
            }}
          >
            <MoreHorizontal size={24} aria-hidden="true" />
          </button>
        </div>
      </nav>
      <div className="activity-rail-spacer" />
      {news}
      <div
        className="workbench-side-icon-bar is-vertical activity-rail-foot"
        data-rail-section="lower"
        data-short={short}
      >
        {cells('lower')}
      </div>
      {/* What a row of More is held as. */}
      {point &&
        destinations.map((item) => (
          <span key={item.id} className="rail-held-tile" data-rail-tile={item.id} aria-hidden="true">
            {item.icon(24)}
          </span>
        ))}
      <div className="sr-only" role="status">
        {said}
      </div>
      <ScmContextMenu
        className="rail-more-menu"
        floating
        anchorRef={moreRef}
        returnFocusRef={returnFocus}
        onClose={close}
        state={
          point && {
            ...point,
            label: t('More'),
            items: [
              ...destinations.map(menuItem),
              {
                id: 'reset',
                label: t('Reset to the default layout'),
                icon: <RotateCcw size={16} aria-hidden="true" />,
                separatorBefore: true,
                disabled: isDefault(layout),
                onSelect: () => {
                  mark();
                  flushSync(() => {
                    resetLayout();
                    setSaid(t('Default layout'));
                  });
                },
              },
            ],
          }
        }
      />
    </>
  );
}

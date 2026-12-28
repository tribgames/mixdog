// The title row of a side view that can stand under another one: its icon while it does, and the menu that moves it or
// takes it out. Without an arrangement around it (the usage popup, the phone) a title is a plain one.
import {
  type ComponentPropsWithoutRef,
  createContext,
  type HTMLAttributes,
  type KeyboardEvent,
  type MouseEvent,
  type ReactNode,
  useContext,
  useMemo,
  useRef,
  useState,
} from 'react';
import { t } from './i18n';
import { isEditableTarget } from './RowOverflowMenu';
import {
  elementMenuPoint,
  isContextMenuKey,
  pointerMenuPoint,
  ScmContextMenu,
  type ScmContextMenuItem,
} from './ScmContextMenu';
import { holdSideView } from './side-view-drag';
import {
  isConversationView,
  isSideViewAttached,
  type SideViewHost,
  type SideViewSpot,
  sideViewHost,
} from './side-view-groups';
import { useSideViewLead } from './side-view-lead';
import type { WorkbenchSide, WorkbenchSideViewDescriptor, WorkbenchSideViewId } from './workbench-side-view-layout';
import type { WorkbenchSideViewLayout } from './workbench-side-view-model';
import './side-view-parts.css';

/** What the titles and icons read and do about where the views stand. */
export interface SideViewArrangement {
  layout: WorkbenchSideViewLayout;
  descriptors: ReadonlyMap<WorkbenchSideViewId, WorkbenchSideViewDescriptor>;
  /** Where the user put it: `panel` also while `layout` has it on the left, for a panel with no room now. */
  sideOf(id: WorkbenchSideViewId): WorkbenchSide | 'panel';
  canMoveTo(id: WorkbenchSideViewId, host: SideViewHost): boolean;
  /** To the end of that side: the side panel, or the group the left shows. */
  moveTo(id: WorkbenchSideViewId, host: SideViewHost): void;
  canPlace(id: WorkbenchSideViewId, spot: SideViewSpot): boolean;
  place(id: WorkbenchSideViewId, spot: SideViewSpot): void;
  takeOut(id: WorkbenchSideViewId): void;
  reset(): void;
}

const ArrangementContext = createContext<SideViewArrangement | null>(null);
export const SideViewArrangementProvider = ArrangementContext.Provider;

export function useSideViewArrangement(): SideViewArrangement | null {
  return useContext(ArrangementContext);
}

/** Whether `view` was moved to the side panel or under another view of the left, on screen or not: the activity rail has
 *  no icon of it then. */
export function standsWithAnother(arrangement: SideViewArrangement | null, view?: WorkbenchSideViewId): boolean {
  if (view === undefined || !arrangement) return false;
  return arrangement.sideOf(view) === 'panel' || isSideViewAttached(arrangement.layout, view);
}

/** A dock's own menu entry that moves its view `id` to the side panel; none where that cannot be. */
export function moveToPanelActions(arrangement: SideViewArrangement | null | undefined, id: WorkbenchSideViewId) {
  if (!arrangement?.canMoveTo(id, 'panel')) return [];
  return [
    {
      id: 'move-panel',
      label: t('Move to the side panel'),
      separatorBefore: true,
      onSelect: () => arrangement.moveTo(id, 'panel'),
    },
  ];
}

function sideViewMenuItems(arrangement: SideViewArrangement, id: WorkbenchSideViewId): ScmContextMenuItem[] {
  const { layout } = arrangement;
  const items: ScmContextMenuItem[] = [];
  if (isSideViewAttached(layout, id))
    items.push({ id: 'take-out', label: t('Take out'), onSelect: () => arrangement.takeOut(id) });
  const host = sideViewHost(layout, id);
  if (host !== 'left' && arrangement.canMoveTo(id, 'left'))
    items.push({ id: 'move-left', label: t('Move to the left'), onSelect: () => arrangement.moveTo(id, 'left') });
  if (host !== 'panel' && arrangement.canMoveTo(id, 'panel'))
    items.push({
      id: 'move-panel',
      label: isConversationView(id) ? t('Move to the side panel') : t('Move to the right'),
      onSelect: () => arrangement.moveTo(id, 'panel'),
    });
  items.push({
    id: 'reset',
    label: t('Back to the first arrangement'),
    separatorBefore: items.length > 0,
    onSelect: () => arrangement.reset(),
  });
  return items;
}

/** Right-click, the menu key and Shift+F10 on `id`'s title or icon, with the menu they open. A text field in the title
 *  keeps its own. */
export function useSideViewMenu(id: WorkbenchSideViewId | null) {
  const arrangement = useSideViewArrangement();
  const [point, setPoint] = useState<{ x: number; y: number } | null>(null);
  const close = () => setPoint(null);
  if (!arrangement || !id) return { menuProps: {}, menu: null, open: false, openAt: undefined };
  const label = arrangement.descriptors.get(id)?.label ?? '';
  return {
    menuProps: {
      // Closed, the menu hands the focus back: to what held it before the press (macOS: with Ctrl), not to the title or icon.
      onMouseDown: (event: MouseEvent<HTMLElement>) => {
        if ((event.button === 2 || event.ctrlKey) && !isEditableTarget(event.target)) event.preventDefault();
      },
      onContextMenu: (event: MouseEvent<HTMLElement>) => {
        if (event.defaultPrevented || isEditableTarget(event.target)) return;
        event.preventDefault();
        setPoint(pointerMenuPoint(event));
      },
      onKeyDown: (event: KeyboardEvent<HTMLElement>) => {
        if (event.defaultPrevented || !isContextMenuKey(event) || isEditableTarget(event.target)) return;
        event.preventDefault();
        setPoint(elementMenuPoint(event.target as Element));
      },
    },
    menu: (
      <ScmContextMenu onClose={close} state={point && { ...point, label, items: sideViewMenuItems(arrangement, id) }} />
    ),
    open: point !== null,
    openAt: (element: Element) => setPoint(elementMenuPoint(element)),
  };
}

type Scope = {
  id: WorkbenchSideViewId;
  /** The pane, for a view each pane has its own of. */
  leafId: string;
  active: boolean;
};

const ScopeContext = createContext<Scope | null>(null);

/** Names the view its children draw the title of. */
export function SideViewScope({
  id,
  leafId = '',
  active,
  children,
}: Omit<Scope, 'leafId'> & { leafId?: string; children: ReactNode }) {
  const scope = useMemo(() => ({ id, leafId, active }), [id, leafId, active]);
  return <ScopeContext.Provider value={scope}>{children}</ScopeContext.Provider>;
}

type TitleParts = { icon: ReactNode; label: HTMLAttributes<HTMLElement> | null };

const PLAIN_TITLE: TitleParts = { icon: null, label: null };
const TitleContext = createContext<TitleParts>(PLAIN_TITLE);

/** The view's title row. `editing`: a text field is open in it, whose text the
 *  pointer selects, so the row does not pick the view up. */
export function SideViewHeader({
  children,
  editing = false,
  ...header
}: ComponentPropsWithoutRef<'header'> & { editing?: boolean }) {
  const scope = useContext(ScopeContext);
  const arrangement = useSideViewArrangement();
  const { menuProps, menu, open, openAt } = useSideViewMenu(scope?.id ?? null);
  const labelRef = useRef<HTMLElement | null>(null);
  useSideViewLead(scope?.id ?? null, scope?.leafId ?? '', scope?.active ?? false, labelRef);
  if (!scope || !arrangement) return <header {...header}>{children}</header>;
  const { id } = scope;
  const { layout } = arrangement;
  const Icon = arrangement.descriptors.get(id)?.icon;
  const grouped = layout.panel?.includes(id) || layout.left.some((group) => group.length > 1 && group.includes(id));
  const parts: TitleParts = {
    icon: grouped && Icon ? <Icon size={16} className="side-view-title-icon" aria-hidden="true" /> : null,
    label: {
      ref: labelRef,
      role: 'button',
      tabIndex: 0,
      'aria-haspopup': 'menu',
      'aria-expanded': open,
      onKeyDown: (event: KeyboardEvent<HTMLElement>) => {
        if (event.key !== 'Enter' && event.key !== ' ') return;
        event.preventDefault();
        openAt?.(event.currentTarget);
      },
    } as HTMLAttributes<HTMLElement>,
  };
  return (
    <>
      {/* biome-ignore lint/a11y/noStaticElementInteractions: the name in it is the button; the row around it is what the pointer picks the view up by. */}
      <header
        {...header}
        {...menuProps}
        data-side-view-title={id}
        data-menu-open={open || undefined}
        data-drag-handle={editing ? undefined : ''}
        draggable={!editing}
        onDragStart={(event) => {
          // The terminal draws beside its part, not in it.
          const view = event.currentTarget.closest<HTMLElement>('[data-side-part], .session-terminal-tabs');
          holdSideView(event.nativeEvent, { id, by: 'title', picture: view ?? event.currentTarget });
        }}
      >
        <TitleContext.Provider value={parts}>{children}</TitleContext.Provider>
      </header>
      {menu}
    </>
  );
}

/** The view's name in its SideViewHeader. */
export function SideViewTitle({
  as: Tag = 'span',
  className = '',
  children,
  ...props
}: HTMLAttributes<HTMLElement> & { as?: 'span' | 'b' }) {
  const { icon, label } = useContext(TitleContext);
  if (!label)
    return (
      <Tag {...props} className={className || undefined}>
        {children}
      </Tag>
    );
  return (
    <>
      {icon}
      <Tag {...props} className={`${className} side-view-name`}>
        <span {...label}>{children}</span>
      </Tag>
    </>
  );
}

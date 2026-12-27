import { ChevronRight } from 'lucide-react';
import type React from 'react';
import { useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';

import { phoneSafeInsets } from './anchored-panel';
import { t } from './i18n';
import { wrappedNavigationIndex } from './list-navigation';
import { MenuCheck } from './menu-check';
import { closeOnUserScroll } from './menu-dismiss';
import { useMobileBack } from './mobile-back';
import { PhoneSheetHead, usePhoneSheet } from './phone-sheet';
import { RailPinIcon } from './RailPinIcon';
import { type Submenu, SubmenuPanel, useSubmenu } from './submenu';

export const ENABLED_MENU_ITEM_SELECTOR =
  "[role='menuitem']:not(:disabled), [role='menuitemradio']:not(:disabled), [role='menuitemcheckbox']:not(:disabled)";

const MENU_NAVIGATION_KEYS = new Set(['ArrowDown', 'ArrowUp', 'Home', 'End']);

/** Roving focus over the enabled items of the menu panel the key was pressed
 *  in, wrapping at both ends. */
export function moveMenuItemFocus(event: React.KeyboardEvent<HTMLElement>): void {
  if (!MENU_NAVIGATION_KEYS.has(event.key)) return;
  const entries = [...event.currentTarget.querySelectorAll<HTMLElement>(ENABLED_MENU_ITEM_SELECTOR)];
  if (!entries.length) return;
  event.preventDefault();
  const current = Math.max(0, entries.indexOf(document.activeElement as HTMLElement));
  entries[wrappedNavigationIndex(event.key, current, entries.length, event.key === 'ArrowUp' ? -1 : 1)]?.focus();
}

export interface ScmContextMenuItem {
  /** Stable semantic action identity; labels and enabled state may update in place. */
  id: string;
  label: string;
  onSelect?(): void;
  /** Open intent (hover, focus, press): prepares what selecting it shows. */
  onPrefetch?(): void;
  disabled?: boolean;
  danger?: boolean;
  separatorBefore?: boolean;
  /** Renders the item as a radio entry (View & Sort). */
  checked?: boolean;
  checkRole?: 'menuitemradio' | 'menuitemcheckbox';
  /** Tooltip; on a DISABLED item this is the reason it cannot run yet. */
  title?: string;
  icon?: React.ReactNode;
  /** Shown after the label (a status dot), before the check. */
  trailing?: React.ReactNode;
  active?: boolean;
  pinned?: boolean;
  /** A separate pin control keeps the destination menu open. */
  onTogglePin?(): void;
  /** What the item is picked up by, for a menu whose items can be dragged out of it. */
  handle?: Pick<
    React.HTMLAttributes<HTMLElement>,
    | 'draggable'
    | 'onDragStart'
    | 'onPointerDown'
    | 'onContextMenu'
    | 'onClickCapture'
    | 'onKeyDown'
    | 'aria-keyshortcuts'
  > & { 'data-drag-handle': string };
  /** It is held now: its row stands empty. */
  held?: boolean;
  /** A submenu that opens beside the item. */
  children?: Omit<ScmContextMenuItem, 'children'>[];
}

/** Item tooltip: the blocking reason when there is one, else the missing-channel note for an unsupported action. */
export function actionTitle(blocked: string | undefined, capable: boolean, missing: () => string): string | undefined {
  if (blocked) return blocked;
  return capable ? undefined : missing();
}

export interface ScmContextMenuState {
  /** Accessible name AND the open-menu identity (drives aria-expanded). */
  label: string;
  /** Optional visible caption above the items; not focusable or selectable. */
  heading?: string;
  /** A menu that asks something: the heading is its question and this line stands under the answers. */
  note?: string;
  /** Shown before the phone sheet's title (a gallery work's thumbnail). */
  headingLeading?: React.ReactNode;
  x: number;
  y: number;
  /** Right-align the menu to x (a menu anchored under a trailing button). */
  alignEnd?: boolean;
  /** Edge the menu flips above when it would overflow below (defaults to y). */
  flipY?: number;
  items: ScmContextMenuItem[];
}

/** Pointer position of a right-click. */
export function pointerMenuPoint(event: { clientX: number; clientY: number }): { x: number; y: number } {
  return { x: event.clientX, y: event.clientY };
}

/** Keyboard invocation has no pointer, so the menu opens under the ROW
 *  (keyboard menus anchor to the focused item). */
export function elementMenuPoint(element: Element | null): { x: number; y: number } {
  const rect = element?.getBoundingClientRect?.();
  return { x: (rect?.left ?? 0) + 8, y: rect?.bottom ?? 0 };
}

/** True for the two shortcuts every platform maps to "open the context menu". */
export function isContextMenuKey(event: { key: string; shiftKey: boolean }): boolean {
  return event.key === 'ContextMenu' || (event.key === 'F10' && event.shiftKey);
}

/** Row handlers that open a context menu: at the pointer on right-click, under
 *  the row on Menu / Shift+F10. */
export function contextMenuRowProps(open: (point: { x: number; y: number }) => void) {
  return {
    onContextMenu(event: React.MouseEvent<HTMLElement>) {
      event.preventDefault();
      open(pointerMenuPoint(event));
    },
    onKeyDown(event: React.KeyboardEvent<HTMLElement>) {
      if (!isContextMenuKey(event)) return;
      event.preventDefault();
      open(elementMenuPoint(event.currentTarget));
    },
  };
}

/** Clamped against the window, exactly like the dock's other overlays: the
 *  dock hugs the window edge, so a menu opened at the pointer would otherwise
 *  run off-screen (anchored-panel.ts keeps the same rule for the panels). */
function menuPosition(
  surface: HTMLElement | null,
  x: number,
  y: number,
  alignEnd = false,
  flipY = y
): React.CSSProperties {
  const width = surface?.offsetWidth || 0;
  const height = surface?.scrollHeight || surface?.offsetHeight || 0;
  const viewportWidth = window.innerWidth || 0;
  const viewportHeight = window.innerHeight || 0;
  // A phone's system bars and notch are off limits too (none on the PC).
  const inset = phoneSafeInsets();
  const minTop = 8 + inset.top;
  const maxBottom = viewportHeight - 8 - inset.bottom;
  const start = alignEnd ? x - width : x;
  const left =
    width && viewportWidth ? Math.max(8 + inset.left, Math.min(start, viewportWidth - width - 8 - inset.right)) : start;
  const top = height && viewportHeight && y + height > maxBottom ? Math.max(minTop, flipY - height) : y;
  return {
    position: 'fixed',
    left,
    top,
    ...(viewportHeight ? { maxHeight: Math.max(120, maxBottom - minTop) } : {}),
  };
}

const hasIcon = (items: Omit<ScmContextMenuItem, 'children'>[]) => items.some((item) => item.icon);

/** One menu entry: its action button, plus the separate pin control when it has one. */
function ScmContextMenuRow({
  item,
  iconColumn,
  submenu,
  onActivate,
}: {
  item: ScmContextMenuItem;
  /** Some row of the menu level has an icon: the others leave its room. */
  iconColumn: boolean;
  /** The menu level's submenus; absent inside a submenu. */
  submenu?: Submenu<string>;
  onActivate(item: ScmContextMenuItem): void;
}) {
  const opener = item.children?.length && submenu ? submenu.trigger(item.id, item.disabled) : null;
  const intent = opener ?? submenu?.item();
  const action = (
    // biome-ignore lint/a11y/useAriaPropsSupportedByRole: role is menuitemradio/menuitemcheckbox whenever checked is defined
    <button
      type="button"
      data-action-id={item.id}
      role={item.checked === undefined ? 'menuitem' : (item.checkRole ?? 'menuitemradio')}
      aria-checked={item.checked}
      aria-current={item.active ? 'page' : undefined}
      className={
        [item.danger ? 'danger' : '', item.separatorBefore ? 'menu-separator' : '', item.active ? 'active' : '']
          .filter(Boolean)
          .join(' ') || undefined
      }
      disabled={item.disabled}
      title={item.title}
      {...item.handle}
      {...intent}
      onPointerEnter={(event) => {
        item.onPrefetch?.();
        intent?.onPointerEnter(event);
      }}
      onFocus={(event) => {
        item.onPrefetch?.();
        intent?.onFocus(event);
      }}
      onPointerDown={(event) => {
        if (event.button === 0) item.onPrefetch?.();
        item.handle?.onPointerDown?.(event);
      }}
      onClick={opener ? opener.onClick : () => onActivate(item)}
    >
      {iconColumn && <span className="dock-scm-context-icon">{item.icon}</span>}
      <span className="dock-scm-context-label">{item.label}</span>
      {item.trailing}
      {item.checked !== undefined && <MenuCheck checked={item.checked} size={12} />}
      {opener && <ChevronRight size={12} aria-hidden="true" />}
    </button>
  );
  if (!item.onTogglePin && !item.handle) return action;
  return (
    <div className="dock-scm-context-menu-row" role="none" data-lifted={item.held ? '' : undefined}>
      {action}
      {item.onTogglePin && (
        <button
          type="button"
          className="dock-scm-context-pin"
          data-pin-id={item.id}
          role="menuitemcheckbox"
          aria-checked={item.pinned}
          aria-label={`${item.pinned ? t('Unpin') : t('Pin')}: ${item.label}`}
          title={item.pinned ? t('Unpin') : t('Pin')}
          {...submenu?.item()}
          onClick={item.onTogglePin}
        >
          <RailPinIcon pinned={Boolean(item.pinned)} size={14} />
        </button>
      )}
    </div>
  );
}

export function ScmContextMenu({
  state,
  onClose,
  anchorRef,
  returnFocusRef,
  className = '',
  floating = false,
}: {
  state: ScmContextMenuState | null;
  onClose(): void;
  anchorRef?: React.RefObject<HTMLElement | null>;
  /** Where focus goes when the menu closes, instead of the element that held it when the menu opened. */
  returnFocusRef?: React.RefObject<HTMLElement | null>;
  className?: string;
  /** On a phone too the menu stands beside what opened it, which stays in reach. */
  floating?: boolean;
}) {
  const panel = useRef<HTMLDivElement>(null);
  const subPanel = useRef<HTMLDivElement>(null);
  const noteId = useId();
  const [style, setStyle] = useState<React.CSSProperties>({ position: 'fixed', left: 0, top: 0 });
  const open = Boolean(state);
  const x = state?.x ?? 0;
  const y = state?.y ?? 0;
  // Id of the item whose submenu is open; a new menu starts with none, an owner's re-render keeps it.
  const [submenuId, setSubmenuId] = useState<string | null>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: another menu is the trigger
  useEffect(() => setSubmenuId(null), [open, state?.label, x, y]);
  const submenu = useSubmenu<string>({
    menuOpen: open,
    openKey: submenuId,
    open: setSubmenuId,
    close: () => setSubmenuId(null),
    panel: () => subPanel.current,
  });
  const phoneSheet = usePhoneSheet(open && !floating, onClose) && !floating;

  useLayoutEffect(() => {
    if (!open || phoneSheet) return;
    setStyle(menuPosition(panel.current, x, y, state?.alignEnd, state?.flipY));
  }, [open, phoneSheet, x, y, state]);

  // Owners may pass a fresh onClose on every render (a live agent update
  // re-renders them): read it through a ref, so only the open transition
  // re-arms the listeners and moves focus, never a re-render.
  const closeRef = useRef(onClose);
  closeRef.current = onClose;
  useEffect(() => {
    if (!open) return undefined;
    const onClose = () => closeRef.current();
    // Keyboard users land ON the menu; closing hands focus back to the row.
    const previous = document.activeElement as HTMLElement | null;
    queueMicrotask(() => panel.current?.querySelector<HTMLButtonElement>(ENABLED_MENU_ITEM_SELECTOR)?.focus());
    const inside = (target: Node | null) =>
      Boolean(panel.current?.contains(target) || subPanel.current?.contains(target));
    const dismiss = (event: Event) => {
      if (inside(event.target as Node) || anchorRef?.current?.contains(event.target as Node)) return;
      onClose();
    };
    const keydown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      // The dock's other Escape handlers (branch panel, row selection) must
      // not fire on the keystroke that only closed this menu or its submenu.
      event.stopPropagation();
      if (!submenu.escape()) onClose();
    };
    document.addEventListener('pointerdown', dismiss, true);
    document.addEventListener('keydown', keydown, true);
    window.addEventListener('resize', onClose);
    const stopScrollDismiss = closeOnUserScroll(onClose, inside);
    return () => {
      document.removeEventListener('pointerdown', dismiss, true);
      document.removeEventListener('keydown', keydown, true);
      window.removeEventListener('resize', onClose);
      stopScrollDismiss();
      const back = returnFocusRef?.current ?? previous;
      // A menu closed because its surface left the screen leaves the keyboard to the surface shown now.
      if (back?.isConnected && !back.closest('[inert]')) back.focus?.();
    };
  }, [open, anchorRef, returnFocusRef, submenu]);

  // ABB: hardware back closes the menu instead of leaving the PWA.
  useMobileBack(open, onClose);

  if (!state) return null;

  const activate = (item: ScmContextMenuItem) => {
    onClose();
    item.onSelect?.();
  };
  const parent = state.items.find((item) => item.id === submenuId);
  const children = parent?.children;
  const iconColumn = hasIcon(state.items);
  const childIconColumn = hasIcon(children ?? []);

  // Roving focus over the items of the panel (menu or submenu) the key was pressed in; Tab leaves the menu.
  const onMenuKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    if (event.key !== 'Tab') return moveMenuItemFocus(event);
    if (event.currentTarget.querySelector(ENABLED_MENU_ITEM_SELECTOR)) onClose();
  };

  return createPortal(
    <div
      className={`dock-scm-context-menu ${className}`.trim()}
      role="menu"
      ref={panel}
      aria-label={state.label}
      aria-describedby={state.note ? noteId : undefined}
      data-question={state.note ? '' : undefined}
      data-phone-sheet={phoneSheet ? '' : undefined}
      style={phoneSheet ? undefined : style}
      onKeyDown={onMenuKeyDown}
      onContextMenu={(event) => event.preventDefault()}
    >
      {phoneSheet ? (
        <PhoneSheetHead title={state.heading ?? state.label}>{state.headingLeading}</PhoneSheetHead>
      ) : (
        state.heading && (
          <div className="dock-scm-context-heading" role="presentation">
            {state.heading}
          </div>
        )
      )}
      {state.items.map((item) => (
        <ScmContextMenuRow key={item.id} item={item} iconColumn={iconColumn} submenu={submenu} onActivate={activate} />
      ))}
      {state.note && (
        <p id={noteId} className="dock-scm-context-note" role="presentation">
          {state.note}
        </p>
      )}
      {parent && children?.length ? (
        <SubmenuPanel
          anchor={submenu.element(parent.id)}
          panelRef={subPanel}
          className="dock-scm-context-menu"
          label={parent.label}
          title={parent.label}
          onBack={() => submenu.escape()}
          onKeyDown={onMenuKeyDown}
        >
          {children.map((item) => (
            <ScmContextMenuRow key={item.id} item={item} iconColumn={childIconColumn} onActivate={activate} />
          ))}
        </SubmenuPanel>
      ) : null}
    </div>,
    document.body
  );
}

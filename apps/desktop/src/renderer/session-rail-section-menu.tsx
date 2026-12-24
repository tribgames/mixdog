// Which sections the session panel shows, as a menu: the panel's own
// right-click, and the pane strip's submenu (dock-icon-visibility.tsx).
import { type ReactNode, type RefObject, useCallback, useEffect, useState } from 'react';
import { t } from './i18n';
import {
  elementMenuPoint,
  isContextMenuKey,
  pointerMenuPoint,
  ScmContextMenu,
  type ScmContextMenuItem,
} from './ScmContextMenu';
import {
  type SessionRailCategory,
  toggleSessionRailSection,
  useHiddenSessionRailSections,
  useSessionRailOrder,
} from './session-rail-folds';

/** The sections' names as their heads write them. */
const SECTION_LABELS: Record<SessionRailCategory, () => string> = {
  info: () => t('Info'),
  context: () => t('Context'),
  goal: () => t('Goal'),
  todo: () => t('To-do'),
  agents: () => t('Agents'),
  shells: () => t('Shell'),
  outputs: () => t('Outputs'),
  changes: () => t('Changes'),
  git: () => t('Git'),
};

/** Every section in the user's order, those with nothing to show now too: a check shows one while it has content. */
export function useSessionRailSectionItems(): Omit<ScmContextMenuItem, 'children'>[] {
  const order = useSessionRailOrder();
  const hidden = useHiddenSessionRailSections();
  return order.map((category) => ({
    id: category,
    label: SECTION_LABELS[category](),
    checked: !hidden.includes(category),
    checkRole: 'menuitemcheckbox',
    onSelect: () => toggleSessionRailSection(category),
  }));
}

/** What the window's own right-click menu serves: a link, an image, a field (main/context-menu.ts). */
const WINDOW_MENU_TARGETS = 'a[href], img, input, textarea, select, [contenteditable]:not([contenteditable="false"])';
/** A view attached under the sections has its own menu (side-view-title.tsx). */
const ATTACHED_VIEW = '.side-panel-part';

function otherMenuTarget(target: EventTarget | null): boolean {
  return Boolean((target as Element | null)?.closest?.(`${WINDOW_MENU_TARGETS}, ${ATTACHED_VIEW}`));
}

/** The pointer is on selected text, whose right-click offers Copy. */
function onSelectedText({ clientX, clientY }: MouseEvent): boolean {
  const selection = window.getSelection();
  if (!selection || selection.isCollapsed || !selection.rangeCount) return false;
  return [...selection.getRangeAt(0).getClientRects()].some(
    (rect) => clientX >= rect.left && clientX <= rect.right && clientY >= rect.top && clientY <= rect.bottom
  );
}

/** The section list a right-click or the context-menu key opens in the panel, wherever nothing in it has a menu. */
export function useSessionRailSectionMenu(panel: RefObject<HTMLElement | null>): ReactNode {
  const [point, setPoint] = useState<{ x: number; y: number } | null>(null);
  const close = useCallback(() => setPoint(null), []);
  const items = useSessionRailSectionItems();
  // Native listeners: the rows are drawn by the pane's conversation through a portal, so their React events reach the
  // conversation and never the panel, while those of a popup a row portals to the body reach no element here.
  useEffect(() => {
    const element = panel.current;
    if (!element) return undefined;
    const onContextMenu = (event: MouseEvent) => {
      if (event.defaultPrevented || otherMenuTarget(event.target) || onSelectedText(event)) return;
      event.preventDefault();
      setPoint(pointerMenuPoint(event));
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || !isContextMenuKey(event) || otherMenuTarget(event.target)) return;
      event.preventDefault();
      setPoint(elementMenuPoint(event.target as Element));
    };
    element.addEventListener('contextmenu', onContextMenu);
    element.addEventListener('keydown', onKeyDown);
    return () => {
      element.removeEventListener('contextmenu', onContextMenu);
      element.removeEventListener('keydown', onKeyDown);
    };
  }, [panel]);
  return <ScmContextMenu onClose={close} state={point && { ...point, label: t('Side panel'), items }} />;
}

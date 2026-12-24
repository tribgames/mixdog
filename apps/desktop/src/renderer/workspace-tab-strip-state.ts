import type React from 'react';
import {
  type RefObject,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useReducer,
  useRef,
  useState,
  startTransition,
} from 'react';
import { flushSync } from 'react-dom';
import { clampOverlayIntoView } from './anchored-panel';
import { cancelLayoutFrame, scheduleLayoutFrame } from './interaction-frame-scheduler';
import { closeOnUserScroll } from './menu-dismiss';
import { useMobileBack } from './mobile-back';
import { ENABLED_MENU_ITEM_SELECTOR } from './ScmContextMenu';
import type { WorkspaceTab } from './nav-types';
import {
  acceptPaneDrag,
  beginPaneDrag,
  currentPaneDrag,
  finishPaneDrag,
  type PaneDragSession,
} from './pane-drag-session';
import { isActiveResize, onActiveResizeEnd } from './resize-gesture';
import {
  TAB_MOTION_SETTLE_MS,
  type SetTabMenu,
  type TabMenuAnchor,
  tabDropIndex,
  tabsWithClosingGhosts,
} from './workspace-tab-layout';

export interface TabRename {
  draft: string | null;
  start(tab: WorkspaceTab): void;
  change(value: string): void;
  commit(tab: WorkspaceTab): void;
  cancel(): void;
}

/** Session tabs rename in place (same commit rules as the sidebar row), and a
 *  New task draft takes a name before its first prompt (a blank one drops it):
 *  the returned function gives each tab its rename, null for a tab that cannot. */
export function useTabRename(
  onRenameSession: ((sessionId: string, title: string) => unknown) | undefined,
  onRenameDraft?: (draft: Extract<WorkspaceTab['selection'], { kind: 'new' }>, title: string) => void
): (tab: WorkspaceTab) => TabRename | null {
  const [renaming, setRenaming] = useState<{ key: string; draft: string; opened: string } | null>(null);
  const renamingRef = useRef(renaming);
  renamingRef.current = renaming;
  const cancelRename = useCallback(() => {
    // Cleared synchronously so the blur fired by the field unmounting cannot commit the draft.
    renamingRef.current = null;
    setRenaming(null);
  }, []);
  const commitRename = useCallback(
    (tab: WorkspaceTab) => {
      const current = renamingRef.current;
      if (!current || current.key !== tab.key) return;
      renamingRef.current = null;
      setRenaming(null);
      const title = current.draft.trim();
      // An untouched draft is no rename, even when the title changed under the open field.
      if (current.draft === current.opened || title === tab.title) return;
      if (tab.selection.kind === 'new') {
        onRenameDraft?.(tab.selection, title);
        return;
      }
      if (!title || tab.selection.kind !== 'session') return;
      void onRenameSession?.(tab.selection.id, title);
    },
    [onRenameSession, onRenameDraft]
  );
  // One identity for the rename actions: the memoised tab cells compare the
  // draft alone (sameTabCell).
  const renameActions = useMemo(
    () => ({
      start: (target: WorkspaceTab) => setRenaming({ key: target.key, draft: target.title, opened: target.title }),
      change: (value: string) => setRenaming((current) => (current ? { ...current, draft: value } : current)),
      commit: commitRename,
      cancel: cancelRename,
    }),
    [commitRename, cancelRename]
  );
  return (tab: WorkspaceTab): TabRename | null => {
    const renames = tab.selection.kind === 'new' ? onRenameDraft : tab.selection.kind === 'session' && onRenameSession;
    if (!renames) return null;
    return { draft: renaming?.key === tab.key ? renaming.draft : null, ...renameActions };
  };
}

/** Tab context menu (Close / Close Others / Close to the Right / Keep Open)
 *  with standard outside-click, Escape, resize, scroll and hardware-back
 *  dismissal, kept on screen by its measured box. It takes focus on its first
 *  item; closing it from inside (Escape, Tab or a chosen item: the returned
 *  close) hands focus back to its tab (`tabButton`), so the next key acts
 *  from there. */
export function useTabMenuDismiss(
  tabMenu: TabMenuAnchor | null,
  tabMenuNode: RefObject<HTMLDivElement | null>,
  setTabMenu: SetTabMenu,
  tabButton: (key: string) => HTMLElement | null | undefined,
  /** A phone's bottom sheet takes its place from the stylesheet, not from its measured box. */
  sheet: boolean
): () => void {
  const closeFromMenu = useCallback(() => {
    if (tabMenu && tabMenuNode.current?.contains(document.activeElement)) {
      tabButton(tabMenu.key)?.focus({ preventScroll: true });
    }
    setTabMenu(null);
  }, [tabMenu, tabMenuNode, setTabMenu, tabButton]);
  useEffect(() => {
    if (!tabMenu) return undefined;
    const closeOutside = (event: PointerEvent) => {
      const target = event.target as Node | null;
      if (target && tabMenuNode.current?.contains(target)) return;
      setTabMenu(null);
    };
    const closeMenu = () => setTabMenu(null);
    const closeOnKey = (event: globalThis.KeyboardEvent) => {
      if (event.key === 'Escape' || event.key === 'Tab') closeFromMenu();
    };
    document.addEventListener('pointerdown', closeOutside);
    document.addEventListener('keydown', closeOnKey);
    window.addEventListener('resize', closeMenu);
    const stopScrollDismiss = closeOnUserScroll(closeMenu, (target) => Boolean(tabMenuNode.current?.contains(target)));
    queueMicrotask(() => tabMenuNode.current?.querySelector<HTMLElement>(ENABLED_MENU_ITEM_SELECTOR)?.focus());
    return () => {
      document.removeEventListener('pointerdown', closeOutside);
      document.removeEventListener('keydown', closeOnKey);
      window.removeEventListener('resize', closeMenu);
      stopScrollDismiss();
    };
  }, [tabMenu, tabMenuNode, setTabMenu, closeFromMenu]);
  // ABB: the context menu closes on hardware back like every other layer.
  useMobileBack(Boolean(tabMenu), () => setTabMenu(null));
  // Menus can anchor hard against the window's right edge; the measured box
  // is what keeps them on screen.
  // biome-ignore lint/correctness/useExhaustiveDependencies: the menu box is re-clamped whenever a menu opens or moves
  useLayoutEffect(() => {
    if (!sheet) clampOverlayIntoView(tabMenuNode.current);
  }, [tabMenu, sheet]);
  return closeFromMenu;
}

/** Layout INPUT: the width the tab run may spend — the shell minus the home
 *  slot, the fixed + slot and the three-control trailing safe zone.
 *  While a divider is dragged the cells follow it without a render: `sizeRun`
 *  writes them itself and says whether that was all the run needed, and the
 *  width is taken in once the drag is over. */
export function useTabRunWidth(
  shellNode: RefObject<HTMLDivElement | null>,
  tabCount: number,
  hasTrailing: boolean,
  sizeRun: RefObject<(available: number) => boolean>
): number {
  const [stripAvailable, setStripAvailable] = useState(0);
  // The cells hold widths a drag wrote, which React does not know of.
  const sized = useRef(false);
  const measureWidths = useCallback(() => {
    const shell = shellNode.current;
    if (!shell) return;
    const width = shell.clientWidth;
    const homeButton = shell.querySelector<HTMLElement>(':scope > .workspace-tab-home');
    const newButton = shell.querySelector<HTMLElement>(':scope > .workspace-tab-new');
    const trailingBox = shell.querySelector<HTMLElement>(':scope > .workspace-tabs-trailing');
    const available =
      width - (homeButton?.offsetWidth ?? 0) - (newButton?.offsetWidth ?? 0) - (trailingBox?.offsetWidth ?? 0);
    const dragging = isActiveResize();
    if (dragging || sized.current) {
      const done = sizeRun.current(available);
      sized.current = dragging && done;
      if (sized.current) return;
    }
    setStripAvailable(available);
  }, [shellNode, sizeRun]);
  // On the next frame: the drag's own commit has laid the panes out by then.
  useEffect(() => {
    const settleKey = {};
    const stop = onActiveResizeEnd(() => {
      if (sized.current) scheduleLayoutFrame(settleKey, measureWidths);
    });
    return () => {
      stop();
      cancelLayoutFrame(settleKey);
    };
  }, [measureWidths]);
  const geometrySnapFrame = useRef(0);
  const observeWidths = useCallback(() => {
    const shell = shellNode.current;
    if (!shell) return;
    shell.dataset.geometrySnap = 'true';
    window.cancelAnimationFrame(geometrySnapFrame.current);
    geometrySnapFrame.current = window.requestAnimationFrame(() => {
      geometrySnapFrame.current = window.requestAnimationFrame(() => {
        geometrySnapFrame.current = 0;
        delete shell.dataset.geometrySnap;
      });
    });
    flushSync(measureWidths);
  }, [measureWidths, shellNode]);
  useEffect(() => () => window.cancelAnimationFrame(geometrySnapFrame.current), []);
  // Shell width drives the Chrome tab-width ladder.
  // biome-ignore lint/correctness/useExhaustiveDependencies: hasTrailing re-attaches the observer when the trailing box mounts or unmounts
  useLayoutEffect(() => {
    const shell = shellNode.current;
    if (!shell || typeof ResizeObserver === 'undefined') return undefined;
    measureWidths();
    const observer = new ResizeObserver(observeWidths);
    observer.observe(shell);
    const trailingBox = shell.querySelector<HTMLElement>(':scope > .workspace-tabs-trailing');
    if (trailingBox) observer.observe(trailingBox);
    return () => observer.disconnect();
  }, [measureWidths, observeWidths, hasTrailing]);
  // Tab-count changes move the available width without resizing the shell —
  // re-measure on those renders too.
  // biome-ignore lint/correctness/useExhaustiveDependencies: tab count and trailing presence move the available width without resizing the shell
  useLayoutEffect(() => {
    measureWidths();
  }, [tabCount, hasTrailing, measureWidths]);
  return stripAvailable;
}

/** The tabs to display: a closed tab stays as a ghost for one motion beat and a
 *  gained tab is marked entering. A same-length change animates nothing. */
export function useTabMotion(tabs: WorkspaceTab[], activeKey: string) {
  const previousTabs = useRef(tabs);
  const previousActiveKey = useRef(activeKey);
  const closingTabs = useRef(
    new Map<string, { tab: WorkspaceTab; after: string | null; before: string | null; active: boolean }>()
  );
  const enteringKeys = useRef(new Set<string>());
  const [, settleTabMotion] = useReducer((count: number) => count + 1, 0);
  const displayTabs = tabsWithClosingGhosts(tabs, previousTabs, closingTabs, enteringKeys, previousActiveKey.current);
  useLayoutEffect(() => {
    previousTabs.current = tabs;
    previousActiveKey.current = activeKey;
  }, [tabs, activeKey]);
  // One beat after the last change the ghosts unmount and the entering marks
  // drop; a change inside the beat restarts it so every tab settles together.
  // biome-ignore lint/correctness/useExhaustiveDependencies: a tab list change restarts the settle beat
  useEffect(() => {
    if (!closingTabs.current.size && !enteringKeys.current.size) return undefined;
    const timer = window.setTimeout(() => {
      closingTabs.current.clear();
      enteringKeys.current.clear();
      settleTabMotion();
    }, TAB_MOTION_SETTLE_MS);
    return () => window.clearTimeout(timer);
  }, [tabs]);
  return { displayTabs, enteringKeys };
}

/** Whether the phone's + was just tapped (until the active tab changes or 800ms
 *  pass), and the + handler; on the phone the navigation commits as a transition. */
export function useNewTaskTap(mobile: boolean, activeKey: string, onNewTask: () => void): [boolean, () => void] {
  const [newTaskTappedFrom, setNewTaskTappedFrom] = useState<string | null>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: the active tab changing is the settle trigger; the body does not read it
  useEffect(() => setNewTaskTappedFrom(null), [activeKey]);
  useEffect(() => {
    if (newTaskTappedFrom === null) return undefined;
    const timer = window.setTimeout(() => setNewTaskTappedFrom(null), 800);
    return () => window.clearTimeout(timer);
  }, [newTaskTappedFrom]);
  const tapNewTask = () => {
    if (!mobile) return onNewTask();
    setNewTaskTappedFrom(activeKey);
    startTransition(onNewTask);
  };
  return [newTaskTappedFrom !== null && newTaskTappedFrom === activeKey, tapNewTask];
}

/** The strip's native drag gestures: a tab (or the whole group, dragged by
 *  the strip itself) starts a pane drag; a tab dropped back on its own strip
 *  reorders at the half-tab drop index. */
export function useTabStripDrag({
  tabs,
  paneId,
  tabStrip,
  tabNodes,
  onReorderTab,
}: {
  tabs: WorkspaceTab[];
  paneId: string;
  tabStrip: RefObject<HTMLElement | null>;
  tabNodes: RefObject<Map<string, HTMLDivElement>>;
  onReorderTab(sourceKey: string, target: string | number): void;
}) {
  const nativeDrag = useRef<PaneDragSession | null>(null);
  const dragSourceMounted = useRef(true);
  const suppressTabClick = useRef('');
  const [draggingKey, setDraggingKey] = useState('');
  const [dropIndex, setDropIndex] = useState<number | null>(null);
  const [draggingGroup, setDraggingGroup] = useState(false);
  const [dragScroll, setDragScroll] = useState(false);

  const clearNativeDrag = useCallback(() => {
    const drag = nativeDrag.current;
    nativeDrag.current = null;
    delete document.body.dataset.tabDragging;
    if (!dragSourceMounted.current) return;
    setDraggingKey('');
    setDraggingGroup(false);
    setDragScroll(false);
    setDropIndex(null);
    if (drag?.kind === 'tab') {
      suppressTabClick.current = drag.key;
      window.setTimeout(() => {
        if (suppressTabClick.current === drag.key) suppressTabClick.current = '';
      }, 0);
    }
  }, []);
  const finishNativeDrag = useCallback(() => finishPaneDrag(), []);
  useEffect(() => {
    dragSourceMounted.current = true;
    return () => {
      dragSourceMounted.current = false;
      if (nativeDrag.current) finishPaneDrag();
      nativeDrag.current = null;
      delete document.body.dataset.tabDragging;
    };
  }, []);

  const startNativeDrag = useCallback(
    (event: React.DragEvent<HTMLElement>, kind: 'tab' | 'group', sourceTab: WorkspaceTab | undefined) => {
      if (!sourceTab) {
        event.preventDefault();
        return;
      }
      const drag: PaneDragSession = {
        kind,
        key: sourceTab.key,
        title: sourceTab.title,
        selection: sourceTab.selection,
        sourceLeafId: paneId,
      };
      beginPaneDrag(event.nativeEvent, drag, event.currentTarget, clearNativeDrag);
      nativeDrag.current = drag;
      if (kind === 'group') setDraggingGroup(true);
      else setDraggingKey(sourceTab.key);
      document.body.dataset.tabDragging = '1';
    },
    [clearNativeDrag, paneId]
  );

  const dropIndexAt = useCallback(
    (clientX: number, target: EventTarget | null): number | null => {
      const strip = tabStrip.current;
      if (!strip) return null;
      return tabDropIndex({ tabs, tabNodes: tabNodes.current, strip, clientX, target });
    },
    [tabs, tabStrip, tabNodes]
  );

  const handleNativeDragOver = useCallback(
    (event: React.DragEvent<HTMLElement>) => {
      const drag = currentPaneDrag();
      if (!drag) return;
      setDragScroll(true);
      if (drag.kind !== 'tab' || drag.sourceLeafId !== paneId) return;
      event.stopPropagation();
      const index = dropIndexAt(event.clientX, event.target);
      const from = tabs.findIndex((tab) => tab.key === drag.key);
      // Beside itself the tab stays where it is: no line, and the strip refuses the drop.
      if (index === null || index === from || index === from + 1) {
        setDropIndex(null);
        return;
      }
      event.preventDefault();
      if (event.dataTransfer) event.dataTransfer.dropEffect = 'move';
      setDropIndex(index);
    },
    [dropIndexAt, paneId, tabs]
  );

  const handleNativeDrop = useCallback(
    (event: React.DragEvent<HTMLElement>) => {
      const drag = currentPaneDrag();
      if (drag?.kind !== 'tab' || drag.sourceLeafId !== paneId) return;
      event.preventDefault();
      event.stopPropagation();
      const index = dropIndexAt(event.clientX, event.target);
      if (index !== null) onReorderTab(drag.key, index);
      acceptPaneDrag();
      setDropIndex(null);
    },
    [dropIndexAt, onReorderTab, paneId]
  );

  const enterStrip = () => setDragScroll(true);
  const leaveStrip = (event: React.DragEvent<HTMLElement>) => {
    if (event.currentTarget.contains(event.relatedTarget as Node | null)) return;
    setDragScroll(false);
    setDropIndex(null);
  };

  return {
    draggingKey,
    dropIndex,
    draggingGroup,
    dragScroll,
    suppressTabClick,
    startNativeDrag,
    finishNativeDrag,
    handleNativeDragOver,
    handleNativeDrop,
    enterStrip,
    leaveStrip,
  };
}

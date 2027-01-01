import React, { type KeyboardEvent, useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { useStableEvent } from './use-stable-event';
import { confirmSessionOpen } from './session-open-intent';
import { Plus, X } from 'lucide-react';

import type { DesktopSessionSummary } from '../shared/contract';
import { sessionAttention } from '../shared/session-attention';
import type { WorkspaceTab } from './nav-types';
import { sessionAttentionOf, useSessionAttentionIndex } from './session-attention-index';
import { t } from './i18n';
import { useMobileRemoteSurface } from './mobile-surface';
import { usePhoneSheet } from './phone-sheet';
import { RemotePcBrandDot } from './RemotePcSwitcher';
import { MixdogMark } from './mixdog-mark';
import { useTabStripReveal } from './use-tab-strip-reveal';
import { calculateChromeTabWidths, type TabMenuAnchor, type SetTabMenu, tabMenuAnchorAt } from './workspace-tab-layout';
import { requestTerminalFocus } from './terminal-command-request';
import {
  type TabRename,
  useNewTaskTap,
  useTabMenuDismiss,
  useTabMotion,
  useTabRename,
  useTabRunWidth,
  useTabStripDrag,
} from './workspace-tab-strip-state';
import { CompactTitleField, SingleTabTitle, titledTab } from './workspace-single-tab-title';
import { prefetchTabSurface, WorkspaceTabCell } from './workspace-tab-cell';
import { workspaceTabContextMenu } from './workspace-tab-context-menu';
import { compactTitleGlyph, isBotTab } from './workspace-tab-glyphs';

export { sessionTabGlyph } from './workspace-tab-glyphs';

interface WorkspaceTabStripProps {
  tabs: WorkspaceTab[];
  activeKey: string;
  activeBusy?: boolean;
  /** Session catalog: the phone tab overview prints each conversation's own
   *  preview line on its card. */
  sessions?: readonly DesktopSessionSummary[];
  workingSessionIds?: ReadonlySet<string>;
  unreadSessionIds?: ReadonlySet<string>;
  /** Only the focused group's strip consumes global close events (Ctrl+W). */
  focused?: boolean;
  /** Owning pane leaf id, stamped on published drag frames. */
  paneId?: string;
  /** Right-edge controls: status, review, panel. */
  trailing?: React.ReactNode;
  onSelectTab(tab: WorkspaceTab): void;
  onCloseTab(...tabs: WorkspaceTab[]): void;
  /** Numeric target is the drop index (tab half rule, container = end). */
  onReorderTab(sourceKey: string, target: string | number): void;
  onPinTab?(tab: WorkspaceTab): void;
  /** Session tabs rename in place on double-click (same commit rules as the sidebar row). */
  onRenameSession?(sessionId: string, title: string): unknown;
  /** A New task draft's tab takes a name the same ways before its first prompt; blank drops it. */
  onRenameDraft?(draft: Extract<WorkspaceTab['selection'], { kind: 'new' }>, title: string): void;
  /** The single-tab title's menu adds or removes the session's favorite. */
  onFavoriteSession?(sessionId: string, favorite: boolean): Promise<void>;
  onNewTask(): void;
  /** Single-tab mode: the header names only the tab the pane shows, with no
   *  tab run and no +; the pane's other tabs stay open behind it. */
  single?: boolean;
  /** Closes this pane of a split; single-tab mode passes it only while split. */
  onClosePane?(): void;
}

const runWidth = (widths: readonly number[]) => widths.reduce((sum, width) => sum + width, 0);

function tabIsWorking(
  tab: WorkspaceTab | undefined,
  active: boolean,
  activeBusy: boolean,
  workingSessionIds: ReadonlySet<string> | undefined
): boolean {
  if (!tab) return false;
  if (tab.selection.kind === 'session') {
    return workingSessionIds?.has(tab.selection.id) === true;
  }
  // activeBusy belongs to the pre-session task owned by this focused strip.
  // Established sessions are keyed exclusively by workingSessionIds so a
  // busy session cannot leak its spinner into the newly selected idle tab.
  return tab.selection.kind === 'new' && active && activeBusy;
}

/** Phone home slot: the brand mark opens the session drawer the desktop
 *  reaches through its activity rail, which the phone has no room for.
 *  Frameless, currentColor strokes. */
function workspaceTabHomeButton() {
  return (
    <button
      type="button"
      className="workspace-tab-home"
      aria-label={t('Toggle session sidebar')}
      onClick={() => window.dispatchEvent(new Event('mixdog:mobile-home'))}
    >
      <MixdogMark className="workspace-tab-home-mark" />
      <RemotePcBrandDot />
    </button>
  );
}

export function workspaceMobileTabPill({
  tabs,
  activeKey,
  activeBusy,
  workingSessionIds,
  attentionIndex,
  pendingNewTask,
  setTabMenu,
  onSelectTab,
  tabRename,
}: {
  onSelectTab(tab: WorkspaceTab): void;
  tabs: WorkspaceTab[];
  activeKey: string;
  activeBusy: boolean;
  workingSessionIds: ReadonlySet<string> | undefined;
  attentionIndex: ReturnType<typeof useSessionAttentionIndex>;
  /** The + was just tapped: name the new task now, before the navigation commits. */
  pendingNewTask: boolean;
  /** The tab menu on a right-click; absent, the pill has none. */
  setTabMenu?: SetTabMenu;
  /** The tab menu's Rename turns the pill into the name field. */
  tabRename?(tab: WorkspaceTab): TabRename | null;
}) {
  const activeTab = titledTab(tabs, activeKey, pendingNewTask);
  const working = !pendingNewTask && tabIsWorking(activeTab, true, activeBusy, workingSessionIds);
  const waiting =
    !pendingNewTask &&
    activeTab?.selection.kind === 'session' &&
    sessionAttentionOf(attentionIndex, activeTab.selection.id, { running: working }) === 'waiting';
  const glyph = compactTitleGlyph(activeTab, working, waiting);
  const rename = activeTab && !pendingNewTask ? (tabRename?.(activeTab) ?? null) : null;
  if (activeTab && rename?.draft != null) {
    return <CompactTitleField tab={activeTab} rename={rename} glyph={glyph} />;
  }
  return (
    <button
      type="button"
      className="workspace-tab-compact-current"
      // A bot chat's glyph is its 16px face: the spinner turns in that slot.
      data-glyph={activeTab && isBotTab(activeTab) ? 'face' : undefined}
      data-tooltip={activeTab?.title}
      onClick={() => {
        if (activeTab && !pendingNewTask && activeTab.key === activeKey) onSelectTab(activeTab);
      }}
      onContextMenu={
        setTabMenu &&
        ((event) => {
          if (!activeTab) return;
          event.preventDefault();
          setTabMenu(tabMenuAnchorAt(activeTab.key, event));
        })
      }
    >
      {glyph}
      <span>{activeTab?.title ?? ''}</span>
    </button>
  );
}

export function WorkspaceTabStrip({
  tabs,
  activeKey,
  activeBusy = false,
  workingSessionIds,
  unreadSessionIds,
  focused = false,
  paneId = '',
  trailing,
  onSelectTab,
  onCloseTab,
  onReorderTab,
  onPinTab,
  onRenameSession,
  onRenameDraft,
  onFavoriteSession,
  sessions,
  onNewTask,
  single = false,
  onClosePane,
}: WorkspaceTabStripProps) {
  const tabRename = useTabRename(onRenameSession, onRenameDraft);
  // The strip's owner hands fresh handlers on every App commit; the cells
  // call them through these, so an unchanged tab skips the commit.
  const selectTabEvent = useStableEvent(onSelectTab);
  const closeTabEvent = useStableEvent(onCloseTab);
  const pinTabEvent = useStableEvent((tab: WorkspaceTab) => onPinTab?.(tab));
  const selectTab = useCallback(
    (tab: WorkspaceTab) => {
      prefetchTabSurface(tab);
      if (tab.selection.kind === 'session') confirmSessionOpen(tab.selection.id);
      // Terminals focus only on a user's request; picking the tab is one.
      if (tab.selection.kind === 'terminal') requestTerminalFocus('', tab.selection.id);
      const startedAt = performance.now();
      selectTabEvent(tab);
      if (!window.mixdogDesktop?.perfLog) return;
      window.requestAnimationFrame(() =>
        window.requestAnimationFrame(() => {
          window.mixdogDesktop?.perfLog?.(
            `tab-switch kind=${tab.selection.kind} paint=${(performance.now() - startedAt).toFixed(0)}ms`
          );
        })
      );
    },
    [selectTabEvent]
  );
  const tabNodes = useRef(new Map<string, HTMLDivElement>());
  const tabStrip = useRef<HTMLElement>(null);
  const [tabMenu, setTabMenu] = useState<TabMenuAnchor | null>(null);
  const tabMenuNode = useRef<HTMLDivElement>(null);
  // Every renderer follows ONE tab-strip layout —
  // tabs shrink to sliver floors and never switch to a device-specific mode.
  const shellNode = useRef<HTMLDivElement>(null);
  // The phone draws the SAME strip as the desktop: real tabs, X, + and the dock toggles. Its only
  // addition is the brand mark at the front, which opens the session drawer
  // the desktop reaches through its activity rail.
  const mobile = useMobileRemoteSurface();
  const [newTaskPending, tapNewTask] = useNewTaskTap(mobile, activeKey, onNewTask);
  // Needs-you and failure signals; working and unread come in as props.
  const attentionIndex = useSessionAttentionIndex();
  const sizeRun = useRef<(available: number) => boolean>(() => false);
  const stripAvailable = useTabRunWidth(shellNode, tabs.length, Boolean(trailing), sizeRun);
  const tabButton = useCallback(
    (key: string) => tabNodes.current.get(key)?.querySelector<HTMLElement>('.workspace-tab-main'),
    []
  );
  const tabMenuSheet = usePhoneSheet(Boolean(tabMenu), () => setTabMenu(null));
  const closeTabMenu = useTabMenuDismiss(tabMenu, tabMenuNode, setTabMenu, tabButton, tabMenuSheet);
  const { displayTabs, enteringKeys } = useTabMotion(tabs, activeKey);
  const setTabNode = useCallback((key: string, node: HTMLDivElement | null) => {
    if (node) tabNodes.current.set(key, node);
    else tabNodes.current.delete(key);
  }, []);
  const onTabKeyDown = useWorkspaceTabCommands({
    tabs,
    activeKey,
    onSelectTab: selectTab,
    onCloseTab,
    onReorderTab,
    tabButton,
  });

  // Global Ctrl+W close shortcut (App owns the key handler). Keep this path
  // immediate; keyboard close should not wait for the 200ms pointer animation.
  useEffect(() => {
    const closeActive = () => {
      if (!focused) return;
      const active = tabs.find((tab) => tab.key === activeKey);
      if (active) onCloseTab(active);
    };
    window.addEventListener('mixdog:close-active-tab', closeActive);
    return () => window.removeEventListener('mixdog:close-active-tab', closeActive);
  }, [activeKey, focused, onCloseTab, tabs]);

  const {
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
  } = useTabStripDrag({ tabs, paneId, tabStrip, tabNodes, onReorderTab });

  // Chromium CalculateTabBounds output for the current strip input; the
  // per-tab width variable pins basis/min/max exactly like gfx::Rect bounds.
  const widthsIn = (available: number) =>
    available > 0
      ? calculateChromeTabWidths(
          tabs.length,
          Math.max(
            0,
            tabs.findIndex((tab) => tab.key === activeKey)
          ),
          available
        )
      : null;
  const chromeWidths = widthsIn(stripAvailable);
  const targetWidth = chromeWidths && runWidth(chromeWidths);
  sizeRun.current = (available) => {
    const widths = widthsIn(available);
    if (!widths || targetWidth === null) return false;
    tabs.forEach((tab, index) => {
      tabNodes.current.get(tab.key)?.style.setProperty('--workspace-tab-current-width', `${widths[index]}px`);
    });
    // A run that overflows is panned to its selected tab, which takes a render.
    return runWidth(widths) <= available && targetWidth <= stripAvailable;
  };
  useTabStripReveal({
    stripRef: tabStrip,
    tabNodes,
    activeKey,
    signature: tabs.map((tab) => `${tab.key}\u0000${tab.title}`).join('\u0001'),
    availableWidth: stripAvailable,
    targetWidth,
  });
  const activeTitle = (tabs.find((tab) => tab.key === activeKey) ?? tabs[0])?.title ?? '';
  return (
    <div
      ref={shellNode}
      className="workspace-tabs-shell"
      data-slot="workspace-tabs"
      data-count={tabs.length}
      data-mobile={mobile ? 'true' : undefined}
      data-single={single ? 'true' : undefined}
      data-focused={focused ? 'true' : 'false'}
    >
      {mobile && workspaceTabHomeButton()}
      {mobile &&
        workspaceMobileTabPill({
          tabs,
          activeKey,
          activeBusy,
          workingSessionIds,
          attentionIndex,
          pendingNewTask: newTaskPending,
          setTabMenu,
          onSelectTab: selectTab,
          tabRename,
        })}
      {single && !mobile && (
        // The tab menu stays off: its Close Others would reach tabs the pane does not show.
        <SingleTabTitle
          tabs={tabs}
          activeKey={activeKey}
          pendingNewTask={newTaskPending}
          sessions={sessions}
          tabRename={tabRename}
          onFavoriteSession={onFavoriteSession}
          onSelectTab={selectTab}
        />
      )}
      {single && onClosePane && (
        <button
          type="button"
          className="workspace-pane-close"
          aria-label={t('Close {{title}}', { title: activeTitle })}
          data-tooltip={t('Close {{title}}', { title: activeTitle })}
          onClick={onClosePane}
        >
          <X size={16} aria-hidden="true" />
        </button>
      )}
      {!mobile && !single && (
        <nav
          ref={tabStrip}
          className={`workspace-tabs${dragScroll ? ' drag-scroll' : ''}`}
          data-slot="workspace-tabs-scroll"
          data-group-dragging={draggingGroup ? 'true' : undefined}
          data-reordering={draggingGroup ? 'true' : undefined}
          draggable
          aria-label={t('Open tabs')}
          onKeyDown={onTabKeyDown}
          onWheel={(event) => {
            // Scroll mapping: the vertical wheel drives the
            // horizontal tab run.
            const strip = tabStrip.current;
            const delta = Math.abs(event.deltaX) > Math.abs(event.deltaY) ? event.deltaX : event.deltaY;
            if (strip && delta) strip.scrollBy?.({ left: delta, behavior: 'auto' });
          }}
          onDragStart={(event) => {
            if (event.target !== event.currentTarget) return;
            startNativeDrag(event, 'group', tabs.find((tab) => tab.key === activeKey) ?? tabs[0]);
          }}
          onDragEnter={enterStrip}
          onDragOver={handleNativeDragOver}
          onDragLeave={leaveStrip}
          onDrop={handleNativeDrop}
          onDragEnd={finishNativeDrag}
        >
          {displayTabs.map(({ tab, closing, active: closedActive }) => {
            // A closing tab stays the very cell that was open (same element
            // type and key), so its width transition starts from where it stands.
            const index = tabs.indexOf(tab);
            const active = closing ? closedActive : tab.key === activeKey;
            const dropLeft = draggingKey && dropIndex !== null && tabs[dropIndex - 1]?.key === tab.key;
            const dropRight = draggingKey && dropIndex !== null && tabs[dropIndex]?.key === tab.key;
            const working = tabIsWorking(tab, active, activeBusy, workingSessionIds);
            const unread = tab.selection.kind === 'session' && unreadSessionIds?.has(tab.selection.id) === true;
            const attention =
              tab.selection.kind === 'session'
                ? sessionAttentionOf(attentionIndex, tab.selection.id, { running: working, unread })
                : sessionAttention({ running: working });
            const pinnedTabWidth = chromeWidths?.[index];
            return (
              <WorkspaceTabCell
                key={tab.key}
                tab={tab}
                paneId={paneId}
                active={active}
                working={working}
                attention={attention}
                dragging={draggingKey === tab.key}
                entering={enteringKeys.current.has(tab.key)}
                closing={closing}
                dropLeft={Boolean(dropLeft)}
                dropRight={Boolean(dropRight)}
                pinnedTabWidth={pinnedTabWidth}
                suppressTabClick={suppressTabClick}
                setTabNode={setTabNode}
                selectTab={selectTab}
                startNativeDrag={startNativeDrag}
                setTabMenu={setTabMenu}
                onCloseTab={closeTabEvent}
                onPinTab={onPinTab ? pinTabEvent : undefined}
                rename={tabRename(tab)}
              />
            );
          })}
        </nav>
      )}
      {/* The fixed add slot is OUTSIDE the horizontal viewport. At a pane's
            320px floor, tabs may scroll but can never paint beneath this
            control or make it disappear. */}
      {!single && (
        <button
          type="button"
          className="workspace-tab-new"
          aria-label={t('New task')}
          data-tooltip={t('New task')}
          onClick={tapNewTask}
        >
          {/* 15px: a ~8.8px cross on the strip's 1.5px line, on the dock toggles' own 28px plate (22-markdown.css),
              centred in this full-height hit slot. */}
          <span className="workspace-tab-new-mark">
            <Plus size={16} aria-hidden="true" />
          </span>
        </button>
      )}
      {tabMenu &&
        workspaceTabContextMenu({
          tabMenu,
          tabs,
          tabMenuNode,
          sheet: tabMenuSheet,
          close: closeTabMenu,
          onCloseTab,
          onPinTab,
          tabRename,
          sessions,
        })}
      {/* Keep the pane's three-control corner zone even when this surface
            owns no controls (for example Studio or a file). Tabs and + must
            never grow into a region that can later gain dock toggles. */}
      <div className="workspace-tabs-trailing">{trailing}</div>
    </div>
  );
}

function useWorkspaceTabCommands({
  tabs,
  activeKey,
  onSelectTab,
  onCloseTab,
  onReorderTab,
  tabButton,
}: Pick<WorkspaceTabStripProps, 'tabs' | 'activeKey' | 'onSelectTab' | 'onCloseTab' | 'onReorderTab'> & {
  tabButton(key: string): HTMLElement | null | undefined;
}) {
  // A tab moved by keyboard keeps the focus in its new place.
  const focusMoved = useRef('');
  useLayoutEffect(() => {
    const key = focusMoved.current;
    if (!key) return;
    focusMoved.current = '';
    tabButton(key)?.focus();
  });
  return useCallback(
    (event: KeyboardEvent<HTMLElement>) => {
      // Strip-scoped commands only. Ctrl+←/→ is owned globally and traverses
      // tabs before crossing pane boundaries; Ctrl+T opens the terminal panel.
      if ((!event.metaKey && !event.ctrlKey) || event.altKey) return;
      if (event.shiftKey) {
        // Ctrl+Shift+PageUp/PageDown moves the focused tab (else the active one) one place.
        if (event.key !== 'PageUp' && event.key !== 'PageDown') return;
        event.preventDefault();
        const focusedKey = (event.target as Element | null)?.closest?.<HTMLElement>('.workspace-tab')?.dataset.tabKey;
        const key = focusedKey || activeKey;
        const at = tabs.findIndex((tab) => tab.key === key);
        const to = event.key === 'PageUp' ? at - 1 : at + 2;
        if (at < 0 || to < 0 || to > tabs.length) return;
        focusMoved.current = key;
        onReorderTab(key, to);
        return;
      }
      const activeIndex = tabs.findIndex((tab) => tab.key === activeKey);
      const select = (index: number) => {
        const tab = tabs[index];
        if (!tab) return false;
        onSelectTab(tab);
        return true;
      };
      let handled = false;

      if (event.key.toLocaleLowerCase() === 'w') {
        const tab = tabs[activeIndex];
        if (tab) {
          onCloseTab(tab);
          handled = true;
        }
      } else if (/^[1-9]$/.test(event.key)) {
        handled = select(Number(event.key) - 1);
      }

      if (handled) event.preventDefault();
    },
    [activeKey, onCloseTab, onReorderTab, onSelectTab, tabs]
  );
}

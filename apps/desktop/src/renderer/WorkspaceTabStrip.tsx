import React, { type KeyboardEvent, memo, useCallback, useEffect, useRef, useState } from 'react';
import { useStableEvent } from './use-stable-event';
import { confirmSessionOpen, prepareSessionOpen, useSessionOpenIntent } from './session-open-intent';
import { createPortal } from 'react-dom';
import { explorerAbsolutePath } from './explorer-tree-model';
import { isRemoteHostRenderer } from './remote-ui-projection';
import {
  ChevronDown,
  FileText,
  FileDiff,
  Folder,
  Globe,
  MessageCircle,
  Plus,
  Sparkles,
  Terminal,
  X,
} from 'lucide-react';

import type { DesktopSessionSummary } from '../shared/contract';
import { sessionAttention, type SessionAttention } from '../shared/session-attention';
import type { WorkspaceTab } from './nav-types';
import { sessionAttentionOf, useSessionAttentionIndex } from './session-attention-index';
import { SessionAttentionGlyph } from './session-status-mark';
import { t } from './i18n';
import { revealFileFromWindow } from './server-transfers';
import { cancelEditorPanePrefetch, prefetchSurfaceForSelection } from './lazy-widgets';
import { useMobileRemoteSurface } from './mobile-surface';
import { PhoneSheetHead, usePhoneSheet } from './phone-sheet';
import { ProgressSpinner } from './ProgressSpinner';
import { RemotePcBrandDot } from './RemotePcSwitcher';
import { MixdogMark } from './mixdog-mark';
import { isAgentChatSession } from './agent-chat-mode';
import { AgentChatTabFace } from './agent-chat-header';
import { useTabStripReveal } from './use-tab-strip-reveal';
import { calculateChromeTabWidths, type TabMenuAnchor, type SetTabMenu, tabMenuAnchorAt } from './workspace-tab-layout';
import { moveMenuItemFocus, ScmContextMenu, type ScmContextMenuItem, type ScmContextMenuState } from './ScmContextMenu';
import { afterMenu, copyMenuItem } from './session-sidebar-menus';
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
  onCloseTab(tab: WorkspaceTab): void;
  /** Numeric target is the drop index (tab half rule, container = end). */
  onReorderTab(sourceKey: string, target: string | number): void;
  onPinTab?(tab: WorkspaceTab): void;
  /** Session tabs rename in place on double-click (same commit rules as the sidebar row). */
  onRenameSession?(sessionId: string, title: string): unknown;
  /** The single-tab title's menu adds or removes the session's favorite. */
  onFavoriteSession?(sessionId: string, favorite: boolean): Promise<void>;
  onNewTask(): void;
  /** Single-tab mode: the header names only the tab the pane shows, with no
   *  tab run and no +; the pane's other tabs stay open behind it. */
  single?: boolean;
  /** Closes this pane of a split; single-tab mode passes it only while split. */
  onClosePane?(): void;
}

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

function prefetchTabSurface(tab: WorkspaceTab, hover = false): void {
  // Shared with the phone tab overview, which warms the same chunks from
  // touch-down because it has no hover to warm them on.
  prefetchSurfaceForSelection(tab.selection, hover);
}

/** Tab-kind glyph for the phone title pill (the full strip keeps its inline
 *  chain untouched for the strip contract tests). */
function TabStatusMark({
  tab,
  attention,
  working,
}: {
  tab: WorkspaceTab;
  attention: SessionAttention | '';
  working: boolean;
}) {
  if (attention === 'needs-you' || attention === 'asking' || attention === 'failed' || attention === 'waiting') {
    return <SessionAttentionGlyph status={attention} name={tab.title} size={14} className="workspace-tab-attention" />;
  }
  if (working) {
    return (
      <ProgressSpinner
        size={14}
        className="workspace-tab-status"
        role="status"
        aria-label={t('{{name}} is working', { name: tab.title })}
      />
    );
  }
  return tabGlyph(tab);
}

/** A session tab's glyph, also on the side panel's sub-agent chip: a bot
 *  chat carries the bot's face, every other chat the bubble. */
export function sessionTabGlyph(sessionId: string, size = 14) {
  if (isAgentChatSession(sessionId)) return <AgentChatTabFace sessionId={sessionId} />;
  return <MessageCircle size={size} />;
}

function tabGlyph(tab: WorkspaceTab, size = 14) {
  switch (tab.selection.kind) {
    case 'project':
      return <Folder size={size} />;
    case 'file':
      return <FileText size={size} />;
    case 'diff':
      return <FileDiff size={size} />;
    case 'studio':
      return <Sparkles size={size} />;
    case 'terminal':
      return <Terminal size={size} />;
    case 'browser':
      return <Globe size={15} />;
    case 'session':
      return sessionTabGlyph(tab.selection.id, size);
    default:
      // Chat/new-task tabs keep the bubble icon.
      return <MessageCircle size={size} />;
  }
}

function menuFileTarget(selection: WorkspaceTab['selection']) {
  if (selection.kind === 'file') {
    return { project: selection.project, rel: selection.rel, accessToken: selection.accessToken };
  }
  if (selection.kind === 'diff') return { project: selection.project, rel: selection.rel, accessToken: undefined };
  return null;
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
  pendingNewTask,
  setTabMenu,
  onSelectTab,
}: {
  onSelectTab(tab: WorkspaceTab): void;
  tabs: WorkspaceTab[];
  activeKey: string;
  activeBusy: boolean;
  workingSessionIds: ReadonlySet<string> | undefined;
  /** The + was just tapped: name the new task now, before the navigation commits. */
  pendingNewTask: boolean;
  /** The tab menu on a right-click; absent, the pill has none. */
  setTabMenu?: SetTabMenu;
}) {
  const pendingTab: WorkspaceTab = { key: '', title: t('New task'), selection: { kind: 'new' } };
  const activeTab = pendingNewTask ? pendingTab : (tabs.find((tab) => tab.key === activeKey) ?? tabs[0]);
  const working = !pendingNewTask && tabIsWorking(activeTab, true, activeBusy, workingSessionIds);
  return (
    <button
      type="button"
      className="workspace-tab-compact-current"
      // A bot chat's glyph is its 16px face: the spinner turns in that slot.
      data-glyph={
        activeTab?.selection.kind === 'session' && isAgentChatSession(activeTab.selection.id) ? 'face' : undefined
      }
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
      {compactTitleGlyph(activeTab, working)}
      <span>{activeTab?.title ?? ''}</span>
    </button>
  );
}

/** The title pill's glyph slot: the spinner while the tab works, else its glyph. */
function compactTitleGlyph(activeTab: WorkspaceTab | undefined, working: boolean) {
  if (working) {
    return (
      <ProgressSpinner
        size={14}
        className="workspace-tab-status"
        role="status"
        aria-label={t('{{name}} is working', { name: activeTab?.title ?? '' })}
      />
    );
  }
  return activeTab && tabGlyph(activeTab);
}

/** The single-tab title's actions on a session, each the app's own: rename in
 *  place, favorite, and copies of the working directory and session id. */
function singleTitleMenuItems(
  tab: WorkspaceTab,
  sessionId: string,
  session: DesktopSessionSummary | undefined,
  rename: TabRename | null,
  onFavoriteSession: WorkspaceTabStripProps['onFavoriteSession'],
  /** The tab as it is now: the catalog may retitle it while the menu is open. */
  liveTab: () => WorkspaceTab | undefined
): ScmContextMenuItem[] {
  const items: ScmContextMenuItem[] = [];
  if (rename) {
    items.push({
      id: 'rename',
      label: t('Rename'),
      onSelect: afterMenu(() => {
        const current = liveTab();
        if (current?.key === tab.key) rename.start(current);
      }),
    });
  }
  if (session && onFavoriteSession && session.archived !== true) {
    items.push({
      id: 'favorite',
      label: session.favorite ? t('Remove from favorites') : t('Add to favorites'),
      onSelect: () => void onFavoriteSession(sessionId, !session.favorite).catch(() => {}),
    });
  }
  if (session?.cwd) items.push(copyMenuItem('copy-working-directory', t('Copy working directory'), session.cwd));
  items.push(copyMenuItem('copy-session-id', t('Copy session ID'), sessionId));
  return items;
}

/** Desktop single-tab header: a session's title is a button (its glyph, its
 *  name and a ⌄) that opens the session's actions; Rename turns
 *  the name into a field in place. A bot chat's title opens its profile; any
 *  other tab's title is plain text. */
function SingleTabTitle({
  tabs,
  activeKey,
  pendingNewTask,
  sessions,
  tabRename,
  onFavoriteSession,
  onSelectTab,
}: {
  tabs: WorkspaceTab[];
  activeKey: string;
  pendingNewTask: boolean;
  sessions: readonly DesktopSessionSummary[] | undefined;
  tabRename(tab: WorkspaceTab): TabRename | null;
  onFavoriteSession: WorkspaceTabStripProps['onFavoriteSession'];
  onSelectTab(tab: WorkspaceTab): void;
}) {
  const button = useRef<HTMLButtonElement>(null);
  const refocus = useRef(false);
  const [menu, setMenu] = useState<ScmContextMenuState | null>(null);
  const pendingTab: WorkspaceTab = { key: '', title: t('New task'), selection: { kind: 'new' } };
  const activeTab = pendingNewTask ? pendingTab : (tabs.find((tab) => tab.key === activeKey) ?? tabs[0]);
  const liveTab = useRef(activeTab);
  liveTab.current = activeTab;
  const tabKey = activeTab?.key;
  // biome-ignore lint/correctness/useExhaustiveDependencies: a menu belongs to the tab it opened on
  useEffect(() => setMenu(null), [tabKey]);
  // The glyph stays as it is while the session works: the title shows no busy state.
  const glyph = activeTab && tabGlyph(activeTab);
  const botChat =
    !pendingNewTask && activeTab?.selection.kind === 'session' && isAgentChatSession(activeTab.selection.id);
  const sessionId =
    !pendingNewTask && !botChat && activeTab?.selection.kind === 'session' ? activeTab.selection.id : '';
  const rename = sessionId && activeTab ? tabRename(activeTab) : null;
  const editing = rename?.draft != null;
  useEffect(() => {
    // A rename ended from the keyboard hands focus back to the title.
    if (editing || !refocus.current) return;
    refocus.current = false;
    button.current?.focus({ preventScroll: true });
  }, [editing]);
  const glyphKind = botChat ? 'face' : undefined;
  if (rename && activeTab && editing) {
    return (
      <div className="workspace-tab-compact-current editing" data-glyph={glyphKind}>
        {glyph}
        <input
          // biome-ignore lint/a11y/noAutofocus: the field opens from the menu's Rename and must take the caret.
          autoFocus
          className="workspace-tab-compact-title-input"
          value={rename.draft ?? ''}
          maxLength={100}
          aria-label={t('Rename {{name}}', { name: activeTab.title })}
          onFocus={(event) => event.currentTarget.select()}
          onInput={(event) => rename.change(event.currentTarget.value)}
          onKeyDown={(event) => {
            event.stopPropagation();
            if (event.key === 'Enter' && !event.nativeEvent.isComposing) {
              event.preventDefault();
              refocus.current = true;
              rename.commit(activeTab);
            } else if (event.key === 'Escape') {
              event.preventDefault();
              refocus.current = true;
              rename.cancel();
            }
          }}
          onBlur={() => rename.commit(activeTab)}
        />
      </div>
    );
  }
  const content = (
    <>
      {glyph}
      <span>{activeTab?.title ?? ''}</span>
    </>
  );
  if (!activeTab || (!sessionId && !botChat)) {
    return (
      <div className="workspace-tab-compact-current" data-tooltip={activeTab?.title}>
        {content}
      </div>
    );
  }
  if (botChat) {
    return (
      <button
        type="button"
        className="workspace-tab-compact-current"
        data-glyph={glyphKind}
        data-tooltip={activeTab.title}
        onClick={() => {
          if (activeTab.key === activeKey) onSelectTab(activeTab);
        }}
      >
        {content}
      </button>
    );
  }
  const session = sessions?.find((row) => row.id === sessionId);
  return (
    <>
      <button
        ref={button}
        type="button"
        className="workspace-tab-compact-current"
        data-tooltip={activeTab.title}
        aria-haspopup="menu"
        aria-expanded={Boolean(menu)}
        onClick={() => {
          if (menu) {
            setMenu(null);
            return;
          }
          const box = button.current?.getBoundingClientRect();
          setMenu({
            label: t('{{title}} tab actions', { title: activeTab.title }),
            x: box?.left ?? 0,
            y: (box?.bottom ?? 0) + 4,
            flipY: box?.top,
            items: singleTitleMenuItems(
              activeTab,
              sessionId,
              session,
              rename,
              onFavoriteSession,
              () => liveTab.current
            ),
          });
        }}
      >
        {content}
        <ChevronDown size={12} className="workspace-tab-compact-chevron" aria-hidden="true" />
      </button>
      <ScmContextMenu state={menu} onClose={() => setMenu(null)} anchorRef={button} />
    </>
  );
}

type WorkspaceTabCellProps = Parameters<typeof workspaceTabNode>[0];

/** Equal when the cell would draw the same: the strip rebuilds every tab
 *  object per commit, so a tab compares by its fields; its handlers are the
 *  strip's stable events, and a rename by its draft (renameActions). */
function sameTabCell(previous: WorkspaceTabCellProps, next: WorkspaceTabCellProps): boolean {
  const a = previous.tab;
  const b = next.tab;
  return (
    a.key === b.key &&
    a.title === b.title &&
    a.selection === b.selection &&
    Boolean(a.preview) === Boolean(b.preview) &&
    Boolean(a.pinned) === Boolean(b.pinned) &&
    Boolean(a.dirty) === Boolean(b.dirty) &&
    previous.active === next.active &&
    previous.working === next.working &&
    previous.attention === next.attention &&
    previous.dragging === next.dragging &&
    previous.entering === next.entering &&
    previous.closing === next.closing &&
    previous.dropLeft === next.dropLeft &&
    previous.dropRight === next.dropRight &&
    previous.pinnedTabWidth === next.pinnedTabWidth &&
    previous.suppressTabClick === next.suppressTabClick &&
    previous.setTabNode === next.setTabNode &&
    previous.selectTab === next.selectTab &&
    previous.startNativeDrag === next.startNativeDrag &&
    previous.setTabMenu === next.setTabMenu &&
    previous.onCloseTab === next.onCloseTab &&
    previous.onPinTab === next.onPinTab &&
    Boolean(previous.rename) === Boolean(next.rename) &&
    previous.rename?.draft === next.rename?.draft &&
    previous.rename?.commit === next.rename?.commit
  );
}

/** One tab of the strip, rendered only when that tab changed: the strip
 *  itself renders on every App commit (a session switch is several). */
const WorkspaceTabCell = memo(function WorkspaceTabCell(props: WorkspaceTabCellProps) {
  const { tab } = props;
  const intent = useSessionOpenIntent(tab.selection.kind === 'session' ? tab.selection.id : '', prepareSessionOpen);
  return workspaceTabNode(props, intent);
}, sameTabCell);

/** One live tab cell: selection, its status readout (the strongest of needs
 *  you, failed, working and unread), the drag source, the middle-click and
 *  context gestures, and the close control. */
function workspaceTabNode(
  {
    tab,
    active,
    working,
    attention,
    dragging,
    entering,
    closing,
    dropLeft,
    dropRight,
    pinnedTabWidth,
    suppressTabClick,
    setTabNode,
    selectTab,
    startNativeDrag,
    setTabMenu,
    onCloseTab,
    onPinTab,
    rename,
  }: {
    tab: WorkspaceTab;
    active: boolean;
    working: boolean;
    attention: SessionAttention | '';
    rename: TabRename | null;
    dragging: boolean;
    entering: boolean;
    closing: boolean;
    dropLeft: boolean;
    dropRight: boolean;
    pinnedTabWidth: number | undefined;
    suppressTabClick: { current: string };
    setTabNode(key: string, node: HTMLDivElement | null): void;
    selectTab(tab: WorkspaceTab): void;
    startNativeDrag(
      event: React.DragEvent<HTMLElement>,
      kind: 'tab' | 'group',
      sourceTab: WorkspaceTab | undefined
    ): void;
    setTabMenu: SetTabMenu;
    onCloseTab(tab: WorkspaceTab): void;
    onPinTab?(tab: WorkspaceTab): void;
  },
  intent: ReturnType<typeof useSessionOpenIntent>
) {
  const editing = rename?.draft != null;
  return (
    <div
      key={tab.key}
      ref={(node) => setTabNode(tab.key, node)}
      className={`workspace-tab ${active ? 'active' : ''} ${tab.preview ? 'preview' : ''} ${tab.dirty ? 'dirty' : ''} ${dragging ? 'dragging' : ''} ${dropLeft ? 'drop-target-left' : ''} ${dropRight ? 'drop-target-right' : ''} ${entering ? 'entering' : ''} ${closing ? 'closing' : ''} ${editing ? 'editing' : ''}`}
      aria-hidden={closing || undefined}
      // A closing cell only plays out its collapse: no focus, no pointer, no drag.
      inert={closing}
      data-closing={closing || undefined}
      data-tab-key={tab.key}
      data-active={active}
      data-working={working || undefined}
      data-attention={attention || undefined}
      aria-grabbed={dragging}
      draggable={!editing && !closing}
      style={
        pinnedTabWidth
          ? ({
              '--workspace-tab-current-width': `${pinnedTabWidth}px`,
            } as React.CSSProperties)
          : undefined
      }
      onPointerEnter={() => prefetchTabSurface(tab, true)}
      onFocusCapture={() => {
        if (closing) return;
        prefetchTabSurface(tab, true);
        intent.handlers.onFocusCapture();
      }}
      onBlur={intent.handlers.onBlur}
      onDragStart={(event) => {
        if (closing || (event.target as Element | null)?.closest?.('.workspace-tab-close')) {
          event.preventDefault();
          return;
        }
        prefetchTabSurface(tab, true);
        event.stopPropagation();
        startNativeDrag(event, 'tab', tab);
      }}
      onPointerDownCapture={intent.handlers.onPointerDownCapture}
      onPointerUpCapture={intent.handlers.onPointerUpCapture}
      onDragEnd={intent.handlers.onDragEnd}
      onPointerCancel={intent.handlers.onPointerCancel}
      onPointerLeave={() => {
        cancelEditorPanePrefetch();
        intent.handlers.onPointerLeave();
      }}
      onMouseDown={(event) => {
        if (closing || event.button !== 1) return;
        event.preventDefault();
        onCloseTab(tab);
      }}
      onDoubleClick={(event) => {
        if (closing || editing || (event.target as Element | null)?.closest?.('.workspace-tab-close')) return;
        onPinTab?.(tab);
        rename?.start(tab);
      }}
      onContextMenu={(event) => {
        if (closing) return;
        intent.finalize();
        if (editing) return;
        event.preventDefault();
        setTabMenu(tabMenuAnchorAt(tab.key, event));
      }}
    >
      {editing && rename && (
        <input
          // biome-ignore lint/a11y/noAutofocus: the rename field opens from an explicit double-click and must take the caret.
          autoFocus
          className="workspace-tab-title-input"
          value={rename.draft ?? ''}
          maxLength={100}
          aria-label={t('Rename {{name}}', { name: tab.title })}
          onFocus={(event) => event.currentTarget.select()}
          onInput={(event) => rename.change(event.currentTarget.value)}
          onClick={(event) => {
            intent.finalize();
            event.stopPropagation();
          }}
          onMouseDown={(event) => event.stopPropagation()}
          onDoubleClick={(event) => event.stopPropagation()}
          onKeyDown={(event) => {
            event.stopPropagation();
            if (event.key === 'Enter' && !event.nativeEvent.isComposing) {
              event.preventDefault();
              rename.commit(tab);
            } else if (event.key === 'Escape') {
              event.preventDefault();
              rename.cancel();
            }
          }}
          onBlur={() => rename.commit(tab)}
        />
      )}
      <button
        type="button"
        className="workspace-tab-main"
        tabIndex={closing ? -1 : undefined}
        onClick={() => {
          if (closing) return;
          try {
            if (suppressTabClick.current === tab.key) {
              suppressTabClick.current = '';
              return;
            }
            selectTab(tab);
          } finally {
            // selectTab confirmed the intent synchronously if it navigated.
            intent.finalize();
          }
        }}
        aria-current={active ? 'page' : undefined}
        // Compact tabs hide the title text; the name must not depend on it.
        aria-label={tab.title}
        data-tooltip={tab.title}
      >
        {/* The tab GLYPH carries the strongest status: the needs-you or
              failure mark, else the progress spinner while the session works
              — no extra dot. */}
        <TabStatusMark tab={tab} attention={attention} working={working} />
        <span className="workspace-tab-title">{tab.title}</span>
        {attention === 'unread' && (
          <i
            className="workspace-tab-unread-dot"
            role="status"
            aria-label={t('{{name}} has new activity', { name: tab.title })}
          />
        )}
      </button>
      <button
        type="button"
        className="workspace-tab-close"
        tabIndex={closing ? -1 : undefined}
        onClick={(event) => {
          event.stopPropagation();
          if (closing) return;
          intent.finalize();
          onCloseTab(tab);
        }}
        aria-label={t('Close {{title}}', { title: tab.title })}
        data-tooltip={t('Close tab')}
      >
        {tab.dirty ? (
          <span className="workspace-tab-dirty-glyph" aria-hidden="true">
            ●
          </span>
        ) : (
          <X size={18} aria-hidden="true" />
        )}
      </button>
    </div>
  );
}

/** Tab context menu (Close / Close Others / Close to the Right / Keep Open /
 *  the file-target paths), portaled to the body at the clamped anchor. */
function workspaceTabContextMenu({
  tabMenu,
  tabs,
  tabMenuNode,
  sheet,
  close,
  onCloseTab,
  onPinTab,
}: {
  tabMenu: TabMenuAnchor;
  tabs: WorkspaceTab[];
  tabMenuNode: React.RefObject<HTMLDivElement | null>;
  /** A phone's bottom sheet named by its tab, in place of the menu at the anchor. */
  sheet: boolean;
  /** Closes the menu, handing focus back to its tab. */
  close(): void;
  onCloseTab(tab: WorkspaceTab): void;
  onPinTab?(tab: WorkspaceTab): void;
}) {
  const menuIndex = tabs.findIndex((row) => row.key === tabMenu.key);
  const menuTab = tabs[menuIndex];
  if (!menuTab) return null;
  const others = tabs.filter((row) => row.key !== menuTab.key);
  const toRight = tabs.slice(menuIndex + 1);
  const fileTarget = menuFileTarget(menuTab.selection);
  const items: Array<{ label: string; disabled?: boolean; run: () => void }> = [
    { label: t('Close'), run: () => onCloseTab(menuTab) },
    {
      label: t('Close Others'),
      disabled: !others.length,
      run: () => {
        for (const row of others) onCloseTab(row);
      },
    },
    {
      label: t('Close to the Right'),
      disabled: !toRight.length,
      run: () => {
        for (const row of toRight) onCloseTab(row);
      },
    },
    ...(onPinTab && menuTab.preview ? [{ label: t('Keep Open'), run: () => onPinTab(menuTab) }] : []),
    ...(fileTarget
      ? [
          {
            label: t('Copy Path'),
            run: () => {
              const absolute = explorerAbsolutePath(fileTarget.project, fileTarget.rel);
              void navigator.clipboard?.writeText(absolute)?.then(undefined, () => {});
            },
          },
          {
            label: t('Copy Relative Path'),
            run: () => {
              void navigator.clipboard?.writeText(fileTarget.rel)?.then(undefined, () => {});
            },
          },
        ]
      : []),
    ...(fileTarget && !isRemoteHostRenderer()
      ? [
          {
            label: t('Reveal in Explorer'),
            run: () => {
              void revealFileFromWindow(fileTarget.project, fileTarget.rel, fileTarget.accessToken);
            },
          },
        ]
      : []),
  ];
  return createPortal(
    <div
      ref={tabMenuNode}
      className="workspace-tab-new-menu workspace-tab-context-menu"
      role="menu"
      aria-label={t('{{title}} tab actions', { title: menuTab.title })}
      data-phone-sheet={sheet ? '' : undefined}
      style={sheet ? undefined : { left: tabMenu.left, top: tabMenu.top }}
      onKeyDown={moveMenuItemFocus}
    >
      {sheet && <PhoneSheetHead title={menuTab.title} />}
      {items.map((item) => (
        <button
          type="button"
          role="menuitem"
          key={item.label}
          disabled={item.disabled}
          onClick={() => {
            close();
            item.run();
          }}
        >
          <span>{item.label}</span>
        </button>
      ))}
    </div>,
    document.body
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
  onFavoriteSession,
  sessions,
  onNewTask,
  single = false,
  onClosePane,
}: WorkspaceTabStripProps) {
  const tabRename = useTabRename(onRenameSession);
  // The strip's owner hands fresh handlers on every App commit; the cells
  // call them through these, so an unchanged tab skips the commit.
  const selectTabEvent = useStableEvent(onSelectTab);
  const closeTabEvent = useStableEvent(onCloseTab);
  const pinTabEvent = useStableEvent((tab: WorkspaceTab) => onPinTab?.(tab));
  // The mobile root marker + device-scale factor install in main.tsx BEFORE
  // the first render — nothing to do here. Installing them any later would
  // cause a visible layout shift on first entry.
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
  const stripAvailable = useTabRunWidth(shellNode, tabs.length, Boolean(trailing));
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
  const chromeWidths =
    stripAvailable > 0
      ? calculateChromeTabWidths(
          tabs.length,
          Math.max(
            0,
            tabs.findIndex((tab) => tab.key === activeKey)
          ),
          stripAvailable
        )
      : null;
  useTabStripReveal({
    stripRef: tabStrip,
    tabNodes,
    activeKey,
    signature: tabs.map((tab) => `${tab.key}\u0000${tab.title}`).join('\u0001'),
    availableWidth: stripAvailable,
    targetWidth: chromeWidths?.reduce((sum, width) => sum + width, 0) ?? null,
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
          pendingNewTask: newTaskPending,
          setTabMenu,
          onSelectTab: selectTab,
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
          {/* Same lucide family and weight as the tab glyphs and dock toggles
              beside it; the codicon + read as a foreign mark. */}
          {/* 15px → a ~8.8px cross on the strip's 1.5px line: at 18px the +
              out-sized the 14px tab labels. The mark is
              the dock toggles' own 28px plate (22-markdown.css), centred in
              this full-height hit slot. */}
          <span className="workspace-tab-new-mark">
            <Plus size={15} aria-hidden="true" />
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
}: Pick<WorkspaceTabStripProps, 'tabs' | 'activeKey' | 'onSelectTab' | 'onCloseTab'>) {
  return useCallback(
    (event: KeyboardEvent<HTMLElement>) => {
      // Strip-scoped commands only. Ctrl+←/→ is owned globally and traverses
      // tabs before crossing pane boundaries; Ctrl+T opens the terminal panel.
      if ((!event.metaKey && !event.ctrlKey) || event.shiftKey || event.altKey) return;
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
    [activeKey, onCloseTab, onSelectTab, tabs]
  );
}

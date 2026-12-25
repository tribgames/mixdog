import { memo } from 'react';
import type React from 'react';
import { prepareSessionOpen, useSessionOpenIntent } from './session-open-intent';
import { X } from 'lucide-react';
import type { SessionAttention } from '../shared/session-attention';
import type { WorkspaceTab } from './nav-types';
import { t } from './i18n';
import { cancelEditorPanePrefetch, prefetchSurfaceForSelection } from './lazy-widgets';
import { tabGrip } from './separate/part-menu';
import { type SetTabMenu, tabMenuAnchorAt } from './workspace-tab-layout';
import type { TabRename } from './workspace-tab-strip-state';
import { isBotTab, TabStatusMark } from './workspace-tab-glyphs';

export function prefetchTabSurface(tab: WorkspaceTab, hover = false): void {
  // Shared with the phone tab overview, which warms the same chunks from
  // touch-down because it has no hover to warm them on.
  prefetchSurfaceForSelection(tab.selection, hover);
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
    previous.paneId === next.paneId &&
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
export const WorkspaceTabCell = memo(function WorkspaceTabCell(props: WorkspaceTabCellProps) {
  const { tab } = props;
  const intent = useSessionOpenIntent(tab.selection.kind === 'session' ? tab.selection.id : '', prepareSessionOpen, {
    leafId: props.paneId,
    warmContext: !props.active && !props.closing && props.rename?.draft == null,
  });
  return workspaceTabNode(props, intent);
}, sameTabCell);

/** One live tab cell: selection, its status readout (the strongest of needs
 *  you, failed, working and unread), the drag source, the middle-click and
 *  context gestures, and the close control. */
function workspaceTabNode(
  {
    tab,
    paneId: _paneId,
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
    paneId?: string;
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
    // biome-ignore lint/a11y/noStaticElementInteractions: the cell is held and dragged by the pointer; its keyboard-operable controls are the nested buttons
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
      data-reordering={dragging ? 'true' : undefined}
      draggable={!editing && !closing}
      style={
        pinnedTabWidth
          ? ({
              '--workspace-tab-current-width': `${pinnedTabWidth}px`,
            } as React.CSSProperties)
          : undefined
      }
      onPointerEnter={() => prefetchTabSurface(tab, true)}
      onFocusCapture={(event) => {
        if (closing) return;
        prefetchTabSurface(tab, true);
        intent.handlers.onFocusCapture(event);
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
      {...tabGrip(tab.selection, !editing && !closing)}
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
        data-glyph={isBotTab(tab) ? 'face' : undefined}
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
        aria-keyshortcuts="Control+Shift+PageUp Control+Shift+PageDown"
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
          <>
            <span className="workspace-tab-dirty-glyph" aria-hidden="true">
              ●
            </span>
            <X size={14} aria-hidden="true" className="workspace-tab-dirty-close" />
          </>
        ) : (
          <X size={14} aria-hidden="true" />
        )}
      </button>
    </div>
  );
}

import { ChevronDown } from 'lucide-react';
import type React from 'react';
import { memo, useCallback } from 'react';
import { t } from './i18n';
import { explorerGitClass, type ExplorerRow } from './explorer-tree-model';
import { cancelEditorPanePrefetch, scheduleEditorPanePrefetch } from './lazy-widgets';
import { SetiFileIcon } from './SetiFileIcon';

/** The pane's row interactions, one set for every row: each names the row it acts on. */
export interface ExplorerRowActions {
  onDragStart(event: React.DragEvent<HTMLButtonElement>, row: ExplorerRow): void;
  onDragOver(event: React.DragEvent<HTMLButtonElement>, row: ExplorerRow): void;
  onDrop(event: React.DragEvent<HTMLButtonElement>, row: ExplorerRow): void;
  onDragEnd(): void;
  onClick(event: React.MouseEvent<HTMLButtonElement>, row: ExplorerRow): void;
  /** Files only: a folder row has no double-click of its own. */
  onDoubleClick(row: ExplorerRow): void;
  onContextMenu(event: React.MouseEvent<HTMLButtonElement>, row: ExplorerRow): void;
}

/** One tree row: the markup and state classes. Interaction is wired by the pane. */
export const ExplorerRowButton = memo(function ExplorerRowButton({
  row,
  badge,
  gitDirChanged,
  changed,
  selected,
  focused,
  cut,
  dragging,
  dropTarget,
  dropInvalid,
  tabbable,
  registerEl,
  actions,
}: {
  row: ExplorerRow;
  badge: string | undefined;
  gitDirChanged: boolean;
  changed: boolean;
  selected: boolean;
  focused: boolean;
  cut: boolean;
  /** Held by the drag in progress: dimmed in place. */
  dragging: boolean;
  /** A folder the drag can land in. */
  dropTarget: boolean;
  /** A folder that refuses what the drag holds. */
  dropInvalid: boolean;
  tabbable: boolean;
  registerEl(rel: string, element: HTMLButtonElement | null): void;
  actions: ExplorerRowActions;
}) {
  const register = useCallback(
    (element: HTMLButtonElement | null) => registerEl(row.rel, element),
    [registerEl, row.rel]
  );
  let className = 'dock-file-row';
  if (!row.dir) className += ` is-file${explorerGitClass(badge)}`;
  if (row.dir && gitDirChanged) className += ' git-dir-changed';
  if (selected) className += ' explorer-selected';
  if (focused) className += ' explorer-focused';
  if (cut) className += ' explorer-cut';
  if (dropTarget) className += ' mx-drop-zone';
  // Indent guides: the CSS rule paints one hairline per ancestor level and
  // only needs the covered width (guides render on hover).
  const guides = row.level > 0 ? ({ '--guide-size': `${row.level * 8}px 100%` } as React.CSSProperties) : undefined;
  return (
    <button
      type="button"
      role="treeitem"
      aria-level={row.level + 1}
      aria-expanded={row.dir ? row.expanded : undefined}
      aria-selected={selected}
      title={row.dir ? undefined : row.rel}
      tabIndex={tabbable ? 0 : -1}
      data-guides={row.level > 0 ? 'true' : undefined}
      data-drag-handle=""
      data-reordering={dragging ? 'true' : undefined}
      data-drag-invalid={dropInvalid ? '' : undefined}
      ref={register}
      className={className}
      style={{ paddingLeft: `calc(var(--mx-explorer-inset, 12px) + ${row.level * 8}px)`, ...guides }}
      draggable
      onPointerEnter={row.dir ? undefined : scheduleEditorPanePrefetch}
      onPointerLeave={row.dir ? undefined : cancelEditorPanePrefetch}
      onFocus={row.dir ? undefined : scheduleEditorPanePrefetch}
      onDragStart={(event) => actions.onDragStart(event, row)}
      onDragOver={(event) => actions.onDragOver(event, row)}
      onDrop={(event) => actions.onDrop(event, row)}
      onDragEnd={actions.onDragEnd}
      onClick={(event) => actions.onClick(event, row)}
      onDoubleClick={row.dir ? undefined : () => actions.onDoubleClick(row)}
      onContextMenu={(event) => actions.onContextMenu(event, row)}
    >
      {/* 16px twistie column on EVERY row (monaco-tl-twistie): files reserve
          the space too, so labels align per depth; the chevron rotates. */}
      <span className={`explorer-twistie${row.dir && !row.expanded ? ' collapsed' : ''}`} aria-hidden="true">
        {row.dir && <ChevronDown size={14} />}
      </span>
      {/* Seti grammar: folders carry only the twistie, files a themed glyph. */}
      {!row.dir && <SetiFileIcon name={row.name} className="dock-file-icon" />}
      <span>{row.name}</span>
      {row.dir && gitDirChanged && <i className="dock-file-changed" aria-hidden="true" />}
      {!row.dir && badge && (
        <em className="dock-file-badge" role="img" aria-label={t('Git status {{badge}}', { badge })}>
          {badge}
        </em>
      )}
      {!row.dir && !badge && changed && <i className="dock-file-changed" aria-hidden="true" />}
    </button>
  );
});

import { emptyStateHost } from './empty-state-host';
import { ChevronDown, FilePlus, FolderPlus, ListCollapse, RefreshCw } from 'lucide-react';
import React, {
  memo,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from 'react';
import { createPortal } from 'react-dom';
import type { DesktopGitStatus } from '../shared/contract';
import { validateExplorerName, wellFormedExplorerName } from './explorer-logic';
import { useExplorerDirs, useExplorerReveal } from './explorer-dir-state';
import { ExplorerRowButton, type ExplorerRowActions } from './explorer-row';
import { ExplorerEditRow, type ExplorerEdit } from './explorer-edit-row';
import {
  explorerCreatedEntry,
  explorerTransferRels,
  transferExplorerEntries,
  trashExplorerEntries,
} from './explorer-mutations';
import { fileErrorCode } from '../shared/file-error-codes';
import {
  explorerAbsolutePath,
  explorerGitDecorations,
  explorerParentRel,
  type ExplorerRow,
} from './explorer-tree-model';
import { COMPOSER_PROJECT_PATHS_MIME } from './composer-support';
import { confirmAction } from './app-confirm';
import { t } from './i18n';
import { ErrorNotice, type ScreenNotice, screenNoticeProps } from './ErrorNotice';
import { openEditorFileExternally } from './editor-external-file';
import { DownloadSessionContext } from './project-file-download';
import { isSshConnectionWindow } from './desktop-connection';
import { confirmServerDelete } from './server-transfers';
import { SetiFileIcon } from './SetiFileIcon';
import { ProjectRecoverySurface } from './ProjectRecoverySurface';
import { explorerContextMenu, useExplorerMenu } from './explorer-context-menu';
import { explorerTreeKeyDown } from './explorer-tree-keys';
import { onWindowDragExit } from './file-drag';

const DRAG_EXPAND_DELAY_MS = 500;
const NO_RELS: ReadonlySet<string> = new Set();

export { SetiFileIcon };

/** A failed Explorer change: an entry another program holds open says so;
 *  an unclassified cause heads with the change that failed. */
function explorerChangeNotice(reason: unknown, name: string, failedChange: string): ScreenNotice {
  if (fileErrorCode(reason) === 'EBUSY') {
    return { summary: t('{{name}} is in use by another program. Close it, then try again.', { name }), error: reason };
  }
  return { failed: failedChange, error: reason };
}

/** What a batch names: its one entry, or how many there are. */
function entriesLabel(rels: readonly string[]): string {
  return rels.length === 1 ? rels[0].split('/').at(-1) || rels[0] : t('{{count}} items', { count: rels.length });
}

function transferNotice(reason: unknown, failed: readonly string[], copy: boolean): ScreenNotice {
  const name = entriesLabel(failed);
  return explorerChangeNotice(
    reason,
    name,
    copy ? t("Couldn't copy {{name}}.", { name }) : t("Couldn't move {{name}}.", { name })
  );
}

/** How a file row's single click opens the file: a touch tap pins it (touch
 *  has no double-click to pin with), any other pointer opens the preview tab
 *  and a double-click pins it. */
function explorerOpenMode(pointerType: string | undefined): 'preview' | 'pinned' {
  return pointerType === 'touch' ? 'pinned' : 'preview';
}

/** An event on the tree's blank area: the tree itself, or its empty-folder
 *  line, which fills the tree and stands in for that area. */
function onTreeBackground(event: { target: EventTarget; currentTarget: EventTarget }): boolean {
  if (event.target === event.currentTarget) return true;
  const target = event.target as Element;
  return target.parentElement === event.currentTarget && target.classList.contains('mx-empty-state');
}

/** Fills a row drag: the dragged paths as plain text and as the composer's
 *  project-path payload, with an "N items" badge for a multi-row drag. */
function fillRowDrag(event: React.DragEvent, projectPath: string, rels: string[]): void {
  event.dataTransfer.effectAllowed = 'copyMove';
  event.dataTransfer.setData('text/plain', rels.join('\n'));
  event.dataTransfer.setData(COMPOSER_PROJECT_PATHS_MIME, JSON.stringify({ projectPath, paths: rels }));
  if (rels.length <= 1) return;
  const ghost = document.createElement('div');
  ghost.className = 'explorer-drag-badge';
  ghost.textContent = `${rels.length} items`;
  document.body.appendChild(ghost);
  try {
    event.dataTransfer.setDragImage(ghost, 0, 0);
  } catch {
    /* jsdom */
  }
  window.setTimeout(() => ghost.remove(), 0);
}

/** The host header's four tree actions, portaled into its slot. */
function ExplorerHeaderActions({
  refreshing,
  canCollapseAll,
  onNewFile,
  onNewFolder,
  onRefresh,
  onCollapseAll,
}: {
  refreshing: boolean;
  canCollapseAll: boolean;
  onNewFile(): void;
  onNewFolder(): void;
  onRefresh(): void;
  onCollapseAll(): void;
}) {
  return (
    <>
      <button type="button" aria-label={t('New file')} data-tooltip={t('New File…')} onClick={onNewFile}>
        <FilePlus size={16} aria-hidden="true" />
      </button>
      <button type="button" aria-label={t('New folder')} data-tooltip={t('New Folder…')} onClick={onNewFolder}>
        <FolderPlus size={16} aria-hidden="true" />
      </button>
      <button
        type="button"
        aria-label={t('Refresh files')}
        data-tooltip={t('Refresh Explorer')}
        disabled={refreshing}
        onClick={onRefresh}
      >
        <RefreshCw size={16} className={refreshing ? 'spin' : undefined} aria-hidden="true" />
      </button>
      <button
        type="button"
        aria-label={t('Collapse all folders')}
        data-tooltip={t('Collapse All')}
        disabled={!canCollapseAll}
        onClick={onCollapseAll}
      >
        <ListCollapse size={16} aria-hidden="true" />
      </button>
    </>
  );
}

export interface ExplorerControls {
  refresh(): void;
  collapseAll(): void;
  newFile(): void;
  newFolder(): void;
  refreshing: boolean;
  canCollapseAll: boolean;
}

export const FilesRootPane = memo(function FilesRootPane({
  projectPath,
  gitStatus,
  changed,
  activeFileKey,
  active,
  readinessKey,
  onReadyChange,
  onOpenFile,
  onRenameEntry,
  onMoveEntry,
  showRootHeader = false,
  rootLabel,
  headerSlot,
  revealDir = false,
  revealNonce = 0,
  onControls,
}: {
  projectPath: string;
  gitStatus: DesktopGitStatus | null;
  changed: Set<string>;
  activeFileKey: string;
  active: boolean;
  readinessKey: string;
  onReadyChange(key: string, ready: boolean): void;
  onOpenFile?(project: string, rel: string, mode?: 'preview' | 'pinned'): void;
  /** Workspace-aware rename: open tabs follow the entry to its new name.
   *  Without it the pane renames on disk only. */
  onRenameEntry?(projectPath: string, relPath: string, newName: string): Promise<void>;
  /** Workspace-aware move: open tabs follow the entry to its new location.
   *  Without it the pane moves on disk only. */
  onMoveEntry?(projectPath: string, relPath: string, targetDirRel: string): Promise<void>;
  showRootHeader?: boolean;
  rootLabel?: string;
  headerSlot?: HTMLElement | null;
  /** The reveal target is a folder: after its ancestors open, it expands too. */
  revealDir?: boolean;
  /** Re-reveals the same target when it changes. */
  revealNonce?: number;
  /** Hands a host header (DockHeaderRow) the tree's own actions. */
  onControls?(controls: ExplorerControls): void;
}) {
  const api = window.mixdogDesktop;
  const sessionId = useContext(DownloadSessionContext);
  // Files and Source Control consume the same project-scoped Git snapshot so
  // their decorations cannot drift after an SCM action.
  const { gitFiles, gitDirs } = useMemo(() => explorerGitDecorations(gitStatus), [gitStatus]);
  // Selection, focus, and clipboard state for the multi-select list.
  const [selected, setSelected] = useState<ReadonlySet<string>>(() => new Set());
  const [focusedRel, setFocusedRel] = useState('');
  const anchorRel = useRef('');
  const [editing, setEditing] = useState<ExplorerEdit | null>(null);
  const editingRef = useRef<ExplorerEdit | null>(null);
  editingRef.current = editing;
  const [editValue, setEditValue] = useState('');
  const [mutationError, setMutationError] = useState<ScreenNotice>('');
  const [clipboard, setClipboard] = useState<{ rels: string[]; cut: boolean } | null>(null);
  const [dropTarget, setDropTarget] = useState<{ rel: string; invalid: boolean } | null>(null);
  const [dragSource, setDragSource] = useState<ReadonlySet<string>>(NO_RELS);
  const rowEls = useRef(new Map<string, HTMLButtonElement>());
  const registerRowEl = useCallback((rel: string, element: HTMLButtonElement | null) => {
    if (element) rowEls.current.set(rel, element);
    else rowEls.current.delete(rel);
  }, []);
  // The rows share one stable set of actions, so a pane render redraws only the rows whose state changed; each
  // action runs the committed render's implementation: a render React set aside (a project switch it yielded in)
  // never hands its handlers to the rows still on screen.
  const rowActionsRef = useRef<ExplorerRowActions | null>(null);
  let renderedRowActions: ExplorerRowActions | null = null;
  useLayoutEffect(() => {
    rowActionsRef.current = renderedRowActions;
  });
  const [rowActions] = useState<ExplorerRowActions>(() => ({
    onDragStart: (event, row) => rowActionsRef.current?.onDragStart(event, row),
    onDragOver: (event, row) => rowActionsRef.current?.onDragOver(event, row),
    onDrop: (event, row) => rowActionsRef.current?.onDrop(event, row),
    onDragEnd: () => rowActionsRef.current?.onDragEnd(),
    onClick: (event, row) => rowActionsRef.current?.onClick(event, row),
    onDoubleClick: (row) => rowActionsRef.current?.onDoubleClick(row),
    onContextMenu: (event, row) => rowActionsRef.current?.onContextMenu(event, row),
  }));
  const cutRels = useMemo(() => new Set(clipboard?.cut ? clipboard.rels : []), [clipboard]);
  const dragRels = useRef<string[]>([]);
  const hoverExpandTimer = useRef(0);
  const clearHoverExpand = useCallback(() => {
    if (hoverExpandTimer.current) {
      window.clearTimeout(hoverExpandTimer.current);
      hoverExpandTimer.current = 0;
    }
  }, []);
  const leaveDrop = useCallback(() => {
    clearHoverExpand();
    setDropTarget(null);
  }, [clearHoverExpand]);
  const endDrag = useCallback(() => {
    leaveDrop();
    dragRels.current = [];
    setDragSource(NO_RELS);
  }, [leaveDrop]);
  useEffect(() => onWindowDragExit(leaveDrop, endDrag), [leaveDrop, endDrag]);
  const typeAhead = useRef({ buffer: '', at: 0 });
  // Folder listing, expansion and refresh live in their own state module; the
  // pane drives them and adds the selection/mutation grammar on top.
  const {
    dirs,
    rows,
    navRows,
    refreshing,
    canCollapseAll,
    patch,
    load,
    toggle,
    expandDir,
    refreshDir,
    refreshTree,
    collapseAll,
  } = useExplorerDirs({
    api,
    projectPath,
    active,
    readinessKey,
    onReadyChange,
    onProjectReset: () => {
      setSelected(new Set());
      setFocusedRel('');
      setEditing(null);
      setClipboard(null);
      setMutationError('');
      endDrag();
    },
  });
  /** Single-row selection: range anchor, selection and focus land together. */
  const selectOnly = (rel: string) => {
    anchorRel.current = rel;
    setSelected(new Set([rel]));
    setFocusedRel(rel);
  };
  /** What an action addresses: the selection, or the focused row alone. */
  const selectionRels = () => {
    if (selected.size > 0) return [...selected];
    return focusedRel ? [focusedRel] : [];
  };
  // Declared BEFORE the empty-project early return below: a hook after it
  // changes the hook count when projectPath flips (pane focus swaps between
  // draft/EMPTY and session snapshots) and crashes the renderer.
  const { setMenu, visibleMenu, menuRef, sheet: menuSheet } = useExplorerMenu();
  useExplorerReveal({
    active,
    projectPath,
    activeFileKey,
    revealNonce,
    revealDir,
    editing: editing !== null,
    tree: { dirs, load, patch, expandDir },
    onRevealed: selectOnly,
    scrollToRow: (rel) => rowEls.current.get(rel)?.scrollIntoView?.({ block: 'nearest' }),
  });
  // The host header drives the tree through one stable handle.
  const latestControls = useRef<ExplorerControls | null>(null);
  const controlsHandle = useRef({
    refresh: () => void latestControls.current?.refresh(),
    collapseAll: () => latestControls.current?.collapseAll(),
    newFile: () => latestControls.current?.newFile(),
    newFolder: () => latestControls.current?.newFolder(),
  });
  useEffect(() => {
    onControls?.({ ...controlsHandle.current, refreshing, canCollapseAll });
  }, [onControls, refreshing, canCollapseAll]);
  if (!projectPath)
    return (
      <p className="utility-dock-empty mx-empty-state" ref={emptyStateHost}>
        {t('Open a project to browse its files.')}
      </p>
    );
  const openFile = (rel: string, mode: 'preview' | 'pinned' = 'preview') =>
    onOpenFile ? onOpenFile(projectPath, rel, mode) : void openEditorFileExternally(projectPath, rel);
  const absOf = (rel: string) => explorerAbsolutePath(projectPath, rel);
  const focusRow = (rel: string, options?: { extend?: boolean; keepSelection?: boolean }) => {
    if (options?.extend) {
      setFocusedRel(rel);
      const anchor = anchorRel.current || rel;
      const from = navRows.findIndex((row) => row.rel === anchor);
      const to = navRows.findIndex((row) => row.rel === rel);
      if (from >= 0 && to >= 0) {
        const [lo, hi] = from < to ? [from, to] : [to, from];
        setSelected(new Set(navRows.slice(lo, hi + 1).map((row) => row.rel)));
      }
    } else if (options?.keepSelection) setFocusedRel(rel);
    else selectOnly(rel);
    const element = rowEls.current.get(rel);
    element?.focus?.({ preventScroll: true });
    element?.scrollIntoView?.({ block: 'nearest' });
  };
  const beginRename = (rel: string, name: string, dir: boolean) => {
    setEditValue(name);
    setEditing({ mode: 'rename', parentRel: explorerParentRel(rel), rel, initial: name, dir });
  };
  /** Directory a row addresses: itself for folders, its parent for files. */
  const rowDirRel = (row: (typeof navRows)[number] | undefined) => {
    if (!row) return '';
    return row.dir ? row.rel : row.parentRel;
  };
  const beginCreate = (dir: boolean, explicitParent?: string) => {
    const focusedRow = navRows.find((row) => row.rel === focusedRel);
    const parentRel = explicitParent !== undefined ? explicitParent : rowDirRel(focusedRow);
    expandDir(parentRel);
    if (!parentRel && showRootHeader) {
      const root = dirs.get('');
      if (root && !root.expanded) patch('', { expanded: true });
    }
    setEditValue('');
    setEditing({ mode: dir ? 'new-folder' : 'new-file', parentRel, rel: '', initial: '', dir });
  };
  const editOriginalName = editing?.mode === 'rename' ? editing.initial : '';
  const editProblem = editing
    ? validateExplorerName({
        name: editValue,
        originalName: editOriginalName,
        siblings: (dirs.get(editing.parentRel)?.entries || []).map((entry) => entry.name),
        allowSegments: editing.mode !== 'rename',
      })
    : null;
  const cancelEdit = () => {
    if (!editingRef.current) return;
    editingRef.current = null;
    setEditing(null);
  };
  /** Re-list the folders a mutation touched: its target and every source parent. */
  const refreshParentsOf = (rels: readonly string[]) => {
    for (const parent of new Set(rels.map(explorerParentRel))) refreshDir(parent);
  };
  const commitEdit = () => {
    const edit = editingRef.current;
    if (!edit) return;
    const value = wellFormedExplorerName(editValue).trim();
    editingRef.current = null;
    setEditing(null);
    if (!value) return;
    setMutationError('');
    if (edit.mode === 'rename') {
      if (value === edit.initial) return;
      const renamed = onRenameEntry
        ? onRenameEntry(projectPath, edit.rel, value)
        : api?.renameProjectEntry?.(projectPath, edit.rel, value);
      void renamed
        ?.then(() => selectOnly(edit.parentRel ? `${edit.parentRel}/${value}` : value))
        .catch((reason) =>
          setMutationError(
            explorerChangeNotice(reason, edit.initial, t("Couldn't rename {{name}}.", { name: edit.initial }))
          )
        )
        .finally(() => refreshDir(edit.parentRel));
      return;
    }
    const dir = edit.mode === 'new-folder';
    void api
      ?.createProjectEntry?.(projectPath, edit.parentRel, value, dir)
      .then(() => {
        const created = explorerCreatedEntry(edit.parentRel, value, dir);
        refreshDir(edit.parentRel);
        // Expand every folder a nested name created (the new entry reveals).
        for (const folderRel of created.expandRels) load(folderRel);
        selectOnly(created.finalRel);
        if (!dir) openFile(created.finalRel, 'preview');
      })
      .catch((reason) => {
        setMutationError(explorerChangeNotice(reason, value, t("Couldn't create {{name}}.", { name: value })));
        refreshDir(edit.parentRel);
      });
  };
  const deleteSelection = () => {
    const rels = selectionRels();
    if (rels.length === 0) return;
    const label = entriesLabel(rels);
    void (async () => {
      // A server window deletes on the server: its trash, or a permanent
      // delete it names as such. Never this PC's recycle bin.
      let options: { permanent: boolean } | undefined;
      if (isSshConnectionWindow()) {
        const confirmed = await confirmServerDelete(api, projectPath, label, rels);
        if (!confirmed) return;
        options = confirmed;
      } else if (
        !(await confirmAction(t('Move {{name}} to the Recycle Bin?', { name: label }), {
          danger: true,
          confirmLabel: t('Delete'),
        }))
      )
        return;
      setMutationError('');
      const { failed, firstError } = await trashExplorerEntries({ api, projectPath, rels, options });
      // Only what survived the delete stays selected, ready for a retry.
      setSelected(new Set(failed));
      setFocusedRel(failed[0] || '');
      if (firstError !== undefined) {
        const name = entriesLabel(failed);
        setMutationError(explorerChangeNotice(firstError, name, t("Couldn't delete {{name}}.", { name })));
      }
      refreshParentsOf(rels);
    })();
  };
  const stashClipboard = (cut: boolean) => {
    const rels = selectionRels();
    if (rels.length) setClipboard({ rels, cut });
  };
  const pasteTargetRel = () => rowDirRel(navRows.find((candidate) => candidate.rel === focusedRel));
  /** After a copy/move: reveal the destination and re-list both sides. */
  const settleTransfer = (targetDirRel: string, rels: readonly string[]) => {
    expandDir(targetDirRel);
    refreshDir(targetDirRel);
    refreshParentsOf(rels);
  };
  const pasteClipboard = async (targetDirRel: string) => {
    if (!clipboard) return;
    setMutationError('');
    const copy = !clipboard.cut;
    const ops = explorerTransferRels(clipboard.rels, targetDirRel, copy);
    const { failed, firstError } = await transferExplorerEntries({
      api,
      projectPath,
      rels: ops,
      targetDirRel,
      copy,
      moveEntry: onMoveEntry,
    });
    // A cut is consumed by its paste; entries that could not move stay cut so
    // the next paste retries exactly them.
    if (clipboard.cut) setClipboard(failed.length ? { rels: failed, cut: true } : null);
    if (firstError !== undefined) setMutationError(transferNotice(firstError, failed, copy));
    settleTransfer(targetDirRel, ops);
  };
  /** Marks the folder a drag is over: one the held entries can land in takes the drop; one they
   *  cannot (itself, its own subtree, a move to where they already are) refuses it. */
  const hoverDrop = (event: React.DragEvent, targetDirRel: string, expandRel: string | null) => {
    const copy = event.ctrlKey || event.altKey;
    const invalid = explorerTransferRels(dragRels.current, targetDirRel, copy).length === 0;
    if (invalid) {
      event.dataTransfer.dropEffect = 'none';
    } else {
      event.preventDefault();
      event.dataTransfer.dropEffect = copy ? 'copy' : 'move';
    }
    if (dropTarget?.rel !== targetDirRel) {
      clearHoverExpand();
      if (expandRel !== null) {
        hoverExpandTimer.current = window.setTimeout(() => expandDir(expandRel), DRAG_EXPAND_DELAY_MS);
      }
    }
    if (dropTarget?.rel !== targetDirRel || dropTarget.invalid !== invalid)
      setDropTarget({ rel: targetDirRel, invalid });
  };
  const performDrop = async (targetDirRel: string, copy: boolean) => {
    const rels = explorerTransferRels(dragRels.current, targetDirRel, copy);
    endDrag();
    if (rels.length === 0) return;
    setMutationError('');
    if (!copy) {
      // explorer.confirmDragAndDrop default: every DnD move asks once.
      const label =
        rels.length === 1
          ? `'${rels[0].split('/').at(-1)}'`
          : t('the following {{count}} items', { count: rels.length });
      if (!(await confirmAction(t('Are you sure you want to move {{name}}?', { name: label })))) return;
    }
    const { failed, firstError } = await transferExplorerEntries({
      api,
      projectPath,
      rels,
      targetDirRel,
      copy,
      moveEntry: onMoveEntry,
    });
    settleTransfer(targetDirRel, rels);
    // Whatever failed to land stays selected where it still is.
    setSelected(new Set(failed));
    setFocusedRel(failed[0] || '');
    if (firstError !== undefined) setMutationError(transferNotice(firstError, failed, copy));
  };
  /** Right-click on the root header or empty tree space: New File / New
   *  Folder / Paste into the project root. */
  const openBackgroundMenu = (event: React.MouseEvent) => {
    event.preventDefault();
    setMenu({
      x: event.clientX,
      y: event.clientY,
      rel: '',
      parent: '',
      name: '',
      isDir: true,
      background: true,
    });
  };
  const onTreeKeyDown = (event: React.KeyboardEvent) =>
    explorerTreeKeyDown(event, {
      absOf,
      beginRename,
      deleteSelection,
      focusRow,
      focusedRel,
      navRows,
      openFile,
      pasteClipboard,
      pasteTargetRel,
      patch,
      selectionRels,
      setSelected,
      stashClipboard,
      toggle,
      typeAhead,
    });
  const rootName =
    projectPath
      .replace(/[\\/]+$/, '')
      .split(/[\\/]/)
      .at(-1) || projectPath;
  latestControls.current = {
    refresh: () => void refreshTree(),
    collapseAll,
    newFile: () => beginCreate(false),
    newFolder: () => beginCreate(true),
    refreshing,
    canCollapseAll,
  };
  const rootExpanded = Boolean(dirs.get('')?.expanded);
  const rootVisible = !showRootHeader || rootExpanded;
  const headerPortal =
    headerSlot &&
    createPortal(
      <ExplorerHeaderActions
        refreshing={refreshing}
        canCollapseAll={canCollapseAll}
        onNewFile={() => beginCreate(false)}
        onNewFolder={() => beginCreate(true)}
        onRefresh={() => void refreshTree()}
        onCollapseAll={collapseAll}
      />,
      headerSlot
    );
  const editRowNode = (level: number): ReactNode =>
    editing ? (
      <ExplorerEditRow
        key="explorer-edit"
        edit={editing}
        value={editValue}
        problem={editProblem}
        level={level}
        onChange={setEditValue}
        onCommit={commitEdit}
        onCancel={cancelEdit}
      />
    ) : null;
  const firstFocusableRel = focusedRel || navRows[0]?.rel || '';
  renderedRowActions = {
    onDragStart: (event, row) => {
      // Dragging outside the selection re-selects the dragged row alone.
      const withinSelection = selected.has(row.rel);
      const rels = withinSelection ? [...selected] : [row.rel];
      if (!withinSelection) selectOnly(row.rel);
      dragRels.current = rels;
      fillRowDrag(event, projectPath, rels);
      // A row taken out of the document mid-drag still gets the native dragend, which never reaches React's root listener.
      event.currentTarget.addEventListener('dragend', endDrag, { once: true });
      // A frame later, so the drag image is taken from the rows before they dim.
      window.requestAnimationFrame(() => {
        if (dragRels.current === rels) setDragSource(new Set(rels));
      });
    },
    onDragOver: (event, row) => {
      if (dragRels.current.length === 0) return;
      event.stopPropagation();
      hoverDrop(event, rowDirRel(row), row.dir && !row.expanded ? row.rel : null);
    },
    onDrop: (event, row) => {
      if (dragRels.current.length === 0) return;
      event.preventDefault();
      event.stopPropagation();
      void performDrop(rowDirRel(row), event.ctrlKey || event.altKey);
    },
    onDragEnd: endDrag,
    onClick: (event, row) => {
      if (event.ctrlKey || event.metaKey) {
        anchorRel.current = row.rel;
        setFocusedRel(row.rel);
        setSelected((current) => {
          const next = new Set(current);
          if (next.has(row.rel)) next.delete(row.rel);
          else next.add(row.rel);
          return next;
        });
        return;
      }
      if (event.shiftKey) {
        focusRow(row.rel, { extend: true });
        return;
      }
      selectOnly(row.rel);
      if (row.dir) toggle(row.rel);
      // A touch tap has no double-click to pin with, so it opens the file
      // pinned; a mouse click keeps the PC preview-then-pin behavior.
      else openFile(row.rel, explorerOpenMode((event.nativeEvent as Partial<PointerEvent>).pointerType));
    },
    onDoubleClick: (row) => openFile(row.rel, 'pinned'),
    onContextMenu: (event, row) => {
      event.preventDefault();
      // A right-click inside the selection keeps it (multi-item actions).
      if (selected.has(row.rel)) setFocusedRel(row.rel);
      else selectOnly(row.rel);
      setMenu({
        x: event.clientX,
        y: event.clientY,
        rel: row.rel,
        parent: row.parentRel,
        name: row.name,
        isDir: row.dir,
      });
    },
  };
  const rowNode = (row: ExplorerRow): ReactNode =>
    row.error ? (
      <ErrorNotice key={row.rel} failed={t("Couldn't list this folder.")} error={row.error} role="status" />
    ) : (
      <ExplorerRowButton
        key={row.rel}
        row={row}
        badge={row.dir ? undefined : gitFiles.get(row.rel)}
        gitDirChanged={row.dir && gitDirs.has(row.rel)}
        changed={changed.has(row.rel)}
        selected={selected.has(row.rel)}
        focused={focusedRel === row.rel}
        cut={cutRels.has(row.rel)}
        dragging={dragSource.has(row.rel)}
        dropTarget={row.dir && dropTarget?.rel === row.rel && !dropTarget.invalid}
        dropInvalid={row.dir && dropTarget?.rel === row.rel && dropTarget.invalid}
        tabbable={firstFocusableRel === row.rel}
        registerEl={registerRowEl}
        actions={rowActions}
      />
    );
  const treeItems: ReactNode[] = [];
  if (editing && editing.mode !== 'rename' && editing.parentRel === '' && rootVisible) {
    treeItems.push(editRowNode(0));
  }
  for (const row of rows) {
    if (editing?.mode === 'rename' && row.rel === editing.rel) {
      treeItems.push(editRowNode(row.level));
      continue;
    }
    treeItems.push(rowNode(row));
    if (editing && editing.mode !== 'rename' && row.dir && row.expanded && row.rel === editing.parentRel) {
      treeItems.push(editRowNode(row.level + 1));
    }
  }
  const rootEntriesEmpty = (dirs.get('')?.entries?.length ?? -1) === 0 && !dirs.get('')?.error;
  return (
    <>
      {headerPortal}
      <ProjectRecoverySurface
        key={projectPath}
        projectPath={projectPath}
        onOpenFile={(_project, rel, mode) => openFile(rel, mode)}
      />
      <div className="dock-files">
        {showRootHeader && (
          <div className="workbench-explorer-root-row">
            <button
              type="button"
              className="workbench-explorer-root"
              aria-expanded={rootExpanded}
              onClick={() => toggle('')}
              onContextMenu={openBackgroundMenu}
            >
              {/* Same rotating twistie as the rows (monaco tree chevron). */}
              <span className={`explorer-twistie${rootExpanded ? '' : ' collapsed'}`} aria-hidden="true">
                <ChevronDown size={14} />
              </span>
              <span title={projectPath}>{rootLabel || rootName}</span>
            </button>
          </div>
        )}
        <div
          className={`dock-files-tree${dropTarget?.rel === '' && !dropTarget.invalid ? ' mx-drop-zone' : ''}`}
          data-drag-invalid={dropTarget?.rel === '' && dropTarget.invalid ? '' : undefined}
          role="tree"
          tabIndex={-1}
          onKeyDown={onTreeKeyDown}
          onDoubleClick={(event) => {
            if (onTreeBackground(event) && !editingRef.current) beginCreate(false);
          }}
          onContextMenu={(event) => {
            // Background right-click (New File / New Folder / Paste on
            // empty space). Rows preventDefault first, so they are excluded here.
            if (event.defaultPrevented) return;
            if ((event.target as HTMLElement).closest?.('.explorer-edit-box')) return;
            openBackgroundMenu(event);
          }}
          onDragOver={(event) => {
            if (dragRels.current.length === 0) return;
            event.stopPropagation();
            hoverDrop(event, '', null);
          }}
          onDrop={(event) => {
            if (dragRels.current.length === 0) return;
            event.preventDefault();
            event.stopPropagation();
            void performDrop('', event.ctrlKey || event.altKey);
          }}
          onDragLeave={(event) => {
            if (onTreeBackground(event)) setDropTarget(null);
          }}
        >
          {rootVisible && treeItems}
          {rootVisible && rows.length === 0 && !editing && rootEntriesEmpty && (
            <p className="utility-dock-empty mx-empty-state" ref={emptyStateHost}>
              {t('Empty folder.')}
            </p>
          )}
          {mutationError && <ErrorNotice {...screenNoticeProps(mutationError)} />}
        </div>
        {visibleMenu &&
          explorerContextMenu({
            sessionId,
            menu: visibleMenu,
            sheet: menuSheet,
            api,
            projectPath,
            selected,
            clipboard,
            menuRef,
            absOf,
            beginCreate,
            beginRename,
            closeMenu: () => setMenu(null),
            deleteSelection,
            openFile,
            pasteClipboard,
            stashClipboard,
          })}
      </div>
    </>
  );
});

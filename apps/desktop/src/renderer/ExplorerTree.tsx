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
import { explorerTypeAheadIndex, validateExplorerName, wellFormedExplorerName } from './explorer-logic';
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
import { DownloadSessionContext, startFolderDownload, startProjectFileDownload } from './project-file-download';
import { isSshConnectionWindow } from './desktop-connection';
import { confirmServerDelete } from './server-transfers';
import { useMobileBack } from './mobile-back';
import { PhoneSheetHead, usePhoneSheet } from './phone-sheet';
import { isPhoneSurfaceMarked } from './mobile-surface';
import { SetiFileIcon } from './SetiFileIcon';
import { useSurfaceActive } from './surface-activity';
import { isRemoteHostRenderer } from './remote-ui-projection';
import { copyTextToClipboard } from './text-format';
import { ProjectRecoverySurface } from './ProjectRecoverySurface';

interface ExplorerMenu {
  x: number;
  y: number;
  rel: string;
  parent: string;
  name: string;
  isDir: boolean;
  background?: boolean;
}

const TYPE_AHEAD_RESET_MS = 700;
const DRAG_EXPAND_DELAY_MS = 500;

export { SetiFileIcon };

/** How a file row's single click opens the file: a touch tap pins it (touch
 *  has no double-click to pin with), any other pointer opens the preview tab
 *  and a double-click pins it. */
/** A failed Explorer change: an entry another program holds open says so;
 *  an unclassified cause heads with the change that failed. */
function explorerChangeNotice(reason: unknown, name: string, failedChange: string): ScreenNotice {
  if (fileErrorCode(reason) === 'EBUSY') {
    return { summary: t('{{name}} is in use by another program. Close it, then try again.', { name }), error: reason };
  }
  return { failed: failedChange, error: reason };
}

/** What a partly failed batch names: its one entry, or how many failed. */
function failedLabel(failed: readonly string[]): string {
  return failed.length === 1
    ? failed[0].split('/').at(-1) || failed[0]
    : t('{{count}} items', { count: failed.length });
}

function transferNotice(reason: unknown, failed: readonly string[], copy: boolean): ScreenNotice {
  const name = failedLabel(failed);
  return explorerChangeNotice(
    reason,
    name,
    copy ? t("Couldn't copy {{name}}.", { name }) : t("Couldn't move {{name}}.", { name })
  );
}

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

/** Right-click command surface. The row menu and the background menu are one
 *  portal over a single command set, so the whole surface lives beside the
 *  pane instead of inside it; the pane only owns where it is anchored. */
function explorerContextMenu({
  sessionId,
  menu,
  sheet,
  api,
  projectPath,
  selected,
  clipboard,
  menuRef,
  absOf,
  beginCreate,
  beginRename,
  closeMenu,
  deleteSelection,
  openFile,
  pasteClipboard,
  stashClipboard,
}: {
  /** The conversation that owns the pane: a paired device downloads as it. */
  sessionId: string;
  menu: ExplorerMenu;
  /** A phone's bottom sheet (useExplorerMenu), named by its row, in place of the menu at the pointer. */
  sheet: boolean;
  api: typeof window.mixdogDesktop;
  projectPath: string;
  selected: ReadonlySet<string>;
  clipboard: { rels: string[]; cut: boolean } | null;
  menuRef: { current: HTMLDivElement | null };
  absOf(rel: string): string;
  beginCreate(dir: boolean, explicitParent?: string): void;
  beginRename(rel: string, name: string, dir: boolean): void;
  closeMenu(): void;
  deleteSelection(): void;
  openFile(rel: string, mode?: 'preview' | 'pinned'): void;
  pasteClipboard(targetDirRel: string): Promise<void>;
  stashClipboard(cut: boolean): void;
}): ReactNode {
  const menuAction = (action: () => void) => () => {
    closeMenu();
    action();
  };
  const remote = isRemoteHostRenderer();
  // A server window's tree IS where its files are shown: no file manager of
  // this PC to reveal them in, and opening means downloading first.
  const serverWindow = isSshConnectionWindow();
  const multi = !menu.background && selected.size > 1 && selected.has(menu.rel);
  let pasteTarget = '';
  if (!menu.background) pasteTarget = menu.isDir ? menu.rel : menu.parent;
  const copyRels = multi ? [...selected] : [menu.rel];
  // Catalog keys only: an interpolated literal ("Delete 3 items")
  // matches no key, so the multi-select label is composed from the
  // same keys the confirm dialog above uses.
  const deleteLabel = multi ? 'Delete {{name}}' : 'Delete';
  const deleteValues = multi ? { name: t('{{count}} items', { count: selected.size }) } : undefined;
  // Keyboard hints mean nothing on a touch-only phone surface.
  const phoneSurface = isPhoneSurfaceMarked();
  const item = (
    label: string,
    onClick: () => void,
    options?: { hint?: string; danger?: boolean; disabled?: boolean; values?: Record<string, unknown> }
  ) => (
    <button
      type="button"
      role="menuitem"
      key={label}
      className={options?.danger ? 'danger' : undefined}
      disabled={options?.disabled}
      onClick={menuAction(onClick)}
    >
      <span>{t(label, options?.values)}</span>
      {options?.hint && !phoneSurface && <span className="dock-file-menu-key">{options.hint}</span>}
    </button>
  );
  // biome-ignore lint/a11y/noAriaHiddenOnFocusable: a decorative <hr> inside the menu is not focusable; hiding it leaves the menu items as the only announced content.
  const sep = (id: string) => <hr key={id} className="dock-file-menu-sep" aria-hidden="true" />;
  return createPortal(
    <div
      className="dock-file-menu"
      role="menu"
      data-phone-sheet={sheet ? '' : undefined}
      style={sheet ? undefined : { left: menu.x, top: menu.y }}
      ref={(element) => {
        menuRef.current = element;
        // Clamp into the viewport: near the bottom/right edge the menu
        // flips inward instead of clipping off-screen.
        if (!element || sheet) return;
        const rect = element.getBoundingClientRect();
        element.style.left = `${Math.max(4, Math.min(menu.x, window.innerWidth - rect.width - 4))}px`;
        element.style.top = `${Math.max(4, Math.min(menu.y, window.innerHeight - rect.height - 4))}px`;
      }}
      onPointerDown={(event) => event.stopPropagation()}
      onContextMenu={(event) => event.preventDefault()}
      onKeyDown={(event) => {
        const entries = [
          ...event.currentTarget.querySelectorAll<HTMLButtonElement>("[role='menuitem']:not(:disabled)"),
        ];
        if (!entries.length) return;
        const current = Math.max(0, entries.indexOf(document.activeElement as HTMLButtonElement));
        let next = -1;
        if (event.key === 'ArrowDown') next = (current + 1) % entries.length;
        else if (event.key === 'ArrowUp') next = (current - 1 + entries.length) % entries.length;
        else if (event.key === 'Home') next = 0;
        else if (event.key === 'End') next = entries.length - 1;
        else if (event.key === 'Tab') {
          closeMenu();
          return;
        } else return;
        event.preventDefault();
        entries[next]?.focus();
      }}
    >
      {sheet && <PhoneSheetHead title={menu.background ? t('Files') : menu.name} />}
      {menu.background ? (
        <>
          {item('New file…', () => beginCreate(false, ''))}
          {item('New folder…', () => beginCreate(true, ''))}
          {sep('bg-clipboard')}
          {item('Paste', () => void pasteClipboard(''), { hint: 'Ctrl+V', disabled: !clipboard })}
          {sep('bg-path')}
          {!remote && !serverWindow && item('Reveal in Explorer', () => void api?.openProjectInExplorer(projectPath))}
          {item(serverWindow ? 'Copy server path' : 'Copy path', () => void copyTextToClipboard(projectPath))}
        </>
      ) : (
        <>
          {!multi && !menu.isDir && item('Open', () => openFile(menu.rel))}
          {!remote &&
            !multi &&
            !menu.isDir &&
            item(
              serverWindow ? 'Download to this PC and open' : 'Open in default app',
              () => void openEditorFileExternally(projectPath, menu.rel)
            )}
          {remote &&
            !multi &&
            !menu.isDir &&
            item('Download / Share', () => void startProjectFileDownload(sessionId, menu.rel))}
          {remote &&
            !multi &&
            menu.isDir &&
            item(
              'Download / Share (zip)',
              () => void startFolderDownload(sessionId, absOf(menu.rel), `${menu.name}.zip`)
            )}
          {!multi && menu.isDir && item('New file…', () => beginCreate(false, menu.rel))}
          {!multi && menu.isDir && item('New folder…', () => beginCreate(true, menu.rel))}
          {!multi && sep('row-open')}
          {item('Cut', () => stashClipboard(true), { hint: 'Ctrl+X' })}
          {item('Copy', () => stashClipboard(false), { hint: 'Ctrl+C' })}
          {!multi && item('Paste', () => void pasteClipboard(pasteTarget), { hint: 'Ctrl+V', disabled: !clipboard })}
          {sep('row-clipboard')}
          {!remote &&
            !serverWindow &&
            !multi &&
            item('Reveal in Explorer', () => void api?.revealFile?.(projectPath, menu.rel))}
          {item(
            serverWindow ? 'Copy server path' : 'Copy path',
            () => void copyTextToClipboard(copyRels.map(absOf).join('\n')),
            {
              hint: 'Shift+Alt+C',
            }
          )}
          {item('Copy relative path', () => void copyTextToClipboard(copyRels.join('\n')))}
          {sep('row-path')}
          {!multi && item('Rename…', () => beginRename(menu.rel, menu.name, menu.isDir), { hint: 'F2' })}
          {item(deleteLabel, deleteSelection, {
            hint: 'Del',
            danger: true,
            values: deleteValues,
          })}
        </>
      )}
    </div>,
    document.body
  );
}

/** Keyboard command surface: navigation, expansion, clipboard, type-ahead.
 *  It reads the same row model and drives the same actions as the menu. */
function explorerTreeKeyDown(
  event: React.KeyboardEvent,
  {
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
  }: {
    absOf(rel: string): string;
    beginRename(rel: string, name: string, dir: boolean): void;
    deleteSelection(): void;
    focusRow(rel: string, options?: { extend?: boolean; keepSelection?: boolean }): void;
    focusedRel: string;
    navRows: readonly ExplorerRow[];
    openFile(rel: string, mode?: 'preview' | 'pinned'): void;
    pasteClipboard(targetDirRel: string): Promise<void>;
    pasteTargetRel(): string;
    patch(rel: string, next: { expanded: boolean }): void;
    selectionRels(): string[];
    setSelected(next: ReadonlySet<string>): void;
    stashClipboard(cut: boolean): void;
    toggle(rel: string): void;
    typeAhead: { current: { buffer: string; at: number } };
  }
): void {
  if ((event.target as HTMLElement).tagName === 'INPUT') return;
  if (navRows.length === 0) return;
  const index = navRows.findIndex((row) => row.rel === focusedRel);
  const row = index >= 0 ? navRows[index] : undefined;
  const focusAt = (nextIndex: number, extend: boolean) => {
    const next = navRows[Math.max(0, Math.min(navRows.length - 1, nextIndex))];
    if (next) focusRow(next.rel, { extend });
  };
  if (event.key === 'ArrowDown') {
    event.preventDefault();
    focusAt(index + 1, event.shiftKey);
  } else if (event.key === 'ArrowUp') {
    event.preventDefault();
    focusAt(index < 0 ? 0 : index - 1, event.shiftKey);
  } else if (event.key === 'Home') {
    event.preventDefault();
    focusAt(0, event.shiftKey);
  } else if (event.key === 'End') {
    event.preventDefault();
    focusAt(navRows.length - 1, event.shiftKey);
  } else if (event.key === 'ArrowRight' && row) {
    event.preventDefault();
    if (row.dir && !row.expanded) toggle(row.rel);
    else if (row.dir && row.expanded) focusAt(index + 1, false);
  } else if (event.key === 'ArrowLeft' && row) {
    event.preventDefault();
    if (row.dir && row.expanded) patch(row.rel, { expanded: false });
    else if (row.parentRel) focusRow(row.parentRel);
  } else if ((event.key === 'Enter' || event.key === ' ') && row) {
    event.preventDefault();
    if (row.dir) toggle(row.rel);
    else openFile(row.rel, 'preview');
  } else if (event.key === 'F2' && row) {
    event.preventDefault();
    beginRename(row.rel, row.name, row.dir);
  } else if (event.key === 'Delete') {
    event.preventDefault();
    deleteSelection();
  } else if (event.key === 'Escape') {
    // list.clear: Escape empties the selection without moving focus.
    event.preventDefault();
    setSelected(new Set());
  } else if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'c') {
    event.preventDefault();
    stashClipboard(false);
  } else if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'x') {
    event.preventDefault();
    stashClipboard(true);
  } else if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'v') {
    event.preventDefault();
    void pasteClipboard(pasteTargetRel());
  } else if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'a') {
    event.preventDefault();
    setSelected(new Set(navRows.map((candidate) => candidate.rel)));
  } else if (event.key.toLowerCase() === 'c' && event.shiftKey && event.altKey && !event.ctrlKey && !event.metaKey) {
    // Copy file path (Shift+Alt+C): absolute paths of the selection.
    event.preventDefault();
    const rels = selectionRels();
    if (rels.length) void copyTextToClipboard(rels.map(absOf).join('\n'));
  } else if (event.key.length === 1 && !event.ctrlKey && !event.metaKey && !event.altKey && /\S/.test(event.key)) {
    const now = performance.now();
    const state = typeAhead.current;
    state.buffer = now - state.at > TYPE_AHEAD_RESET_MS ? event.key : state.buffer + event.key;
    state.at = now;
    const next = explorerTypeAheadIndex(
      navRows.map((candidate) => candidate.name),
      Math.max(0, index),
      state.buffer
    );
    if (next >= 0) focusRow(navRows[next].rel);
  }
}

/** The right-click menu's state and its dismissal rules. */
function useExplorerMenu() {
  const [menu, setMenu] = useState<ExplorerMenu | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);
  // The menu escapes the clipping Dock through a body portal. Retained tabs
  // stay mounted, so their active signal must hide and clear that portal when
  // the user switches views.
  const surfaceActive = useSurfaceActive();
  const visibleMenu = surfaceActive ? menu : null;
  useEffect(() => {
    if (!surfaceActive && menu) setMenu(null);
  }, [menu, surfaceActive]);
  useEffect(() => {
    if (!visibleMenu) return undefined;
    // Keyboard users land ON the menu; closing hands focus back to the row
    // (same grammar as ScmContextMenu).
    const previous = document.activeElement as HTMLElement | null;
    queueMicrotask(() =>
      menuRef.current?.querySelector<HTMLButtonElement>("[role='menuitem']:not(:disabled)")?.focus()
    );
    const close = () => setMenu(null);
    const keydown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      // The tree's own Escape handler (clear selection) must not fire on the
      // keystroke that only closed this menu.
      event.stopPropagation();
      close();
    };
    window.addEventListener('pointerdown', close);
    window.addEventListener('blur', close);
    document.addEventListener('keydown', keydown, true);
    return () => {
      window.removeEventListener('pointerdown', close);
      window.removeEventListener('blur', close);
      document.removeEventListener('keydown', keydown, true);
      if (previous?.isConnected) previous.focus?.();
    };
  }, [visibleMenu]);
  // ABB: hardware back closes the menu instead of leaving the PWA.
  useMobileBack(Boolean(visibleMenu), () => setMenu(null));
  const sheet = usePhoneSheet(Boolean(visibleMenu), () => setMenu(null));
  return { setMenu, visibleMenu, menuRef, sheet };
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
  const [dropTarget, setDropTarget] = useState<string | null>(null);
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
    const label =
      rels.length === 1 ? rels[0].split('/').at(-1) || rels[0] : t('{{count}} items', { count: rels.length });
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
        const name = failedLabel(failed);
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
  const clearHoverExpand = () => {
    if (hoverExpandTimer.current) {
      window.clearTimeout(hoverExpandTimer.current);
      hoverExpandTimer.current = 0;
    }
  };
  const performDrop = async (targetDirRel: string, copy: boolean) => {
    const rels = explorerTransferRels(dragRels.current, targetDirRel, copy);
    dragRels.current = [];
    clearHoverExpand();
    setDropTarget(null);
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
    },
    onDragOver: (event, row) => {
      if (dragRels.current.length === 0) return;
      event.preventDefault();
      event.stopPropagation();
      event.dataTransfer.dropEffect = event.ctrlKey || event.altKey ? 'copy' : 'move';
      const target = rowDirRel(row);
      if (dropTarget !== target) {
        clearHoverExpand();
        setDropTarget(target);
        if (row.dir && !row.expanded) {
          hoverExpandTimer.current = window.setTimeout(() => expandDir(row.rel), DRAG_EXPAND_DELAY_MS);
        }
      }
    },
    onDrop: (event, row) => {
      event.preventDefault();
      event.stopPropagation();
      void performDrop(rowDirRel(row), event.ctrlKey || event.altKey);
    },
    onDragEnd: () => {
      dragRels.current = [];
      clearHoverExpand();
      setDropTarget(null);
    },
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
        dropTarget={dropTarget !== null && row.dir && row.rel === dropTarget}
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
          className={`dock-files-tree${dropTarget === '' ? ' explorer-drop-root' : ''}`}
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
            event.preventDefault();
            event.dataTransfer.dropEffect = event.ctrlKey || event.altKey ? 'copy' : 'move';
            if (dropTarget !== '') {
              clearHoverExpand();
              setDropTarget('');
            }
          }}
          onDrop={(event) => {
            event.preventDefault();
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

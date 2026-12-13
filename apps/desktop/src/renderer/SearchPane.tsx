import { defaultRangeExtractor, observeElementRect, type Range, useVirtualizer } from '@tanstack/react-virtual';
import { Search, X } from 'lucide-react';
import { memo, type ReactNode, useCallback, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { DesktopGitStatus, DesktopWorkspaceTextFileResult } from '../shared/contract';
import { ErrorNotice } from './ErrorNotice';
import { FilesRootPane, SetiFileIcon } from './ExplorerTree';
import { t } from './i18n';
import { cancelEditorPanePrefetch, scheduleEditorPanePrefetch } from './lazy-widgets';
import { useWorkspaceSearch, type SearchContentResults, type SearchNameResults } from './use-workspace-search';
import { emptyStateHost } from './empty-state-host';

const EMPTY_CHANGED_FILES = new Set<string>();
const ignoreFilesReadyChange = () => {};

/** File name and parent folder of a project-relative result path. */
function splitRelPath(relPath: string): { name: string; parent: string } {
  const normalized = relPath.replace(/\\/g, '/');
  const split = normalized.lastIndexOf('/');
  return split >= 0
    ? { name: normalized.slice(split + 1), parent: normalized.slice(0, split) }
    : { name: normalized, parent: '' };
}

/** Lists up to this many items render whole; a longer one mounts the items near the viewport. */
const RESULT_WINDOW_MIN = 60;
/** Items kept mounted past each viewport edge: a fling or a Tab press lands on items that exist. */
const RESULT_OVERSCAN = 16;
const NAME_ROW_ESTIMATE = 31;
const FILE_SUMMARY_ESTIMATE = 29;
const MATCH_ROW_ESTIMATE = 24;

type MeasureItem = (element: Element | null) => void;

/** The items of one results list, under its summary line inside the scrolling results box `scrollEl`. A long list
 *  mounts the items near the viewport, plus the one holding focus and its two neighbours (Tab and Shift+Tab walk on
 *  from it wherever the list is scrolled), with spacers at their measured heights for the rest. Each item element
 *  carries `data-index` and, while windowed, the `measure` ref. */
function WindowedResults({
  scrollEl,
  count,
  estimateSize,
  getItemKey,
  renderItem,
}: {
  scrollEl: HTMLDivElement | null;
  count: number;
  estimateSize(index: number): number;
  getItemKey(index: number): string;
  renderItem(index: number, measure?: MeasureItem): ReactNode;
}) {
  const windowed = count > RESULT_WINDOW_MIN;
  const startRef = useRef<HTMLDivElement>(null);
  const [margin, setMargin] = useState(0);
  const [focused, setFocused] = useState(-1);
  const [initialRect] = useState(() => ({ width: 0, height: window.innerHeight }));
  const rangeExtractor = useCallback(
    (range: Range) => {
      const indexes = new Set(defaultRangeExtractor(range));
      if (focused >= 0) {
        for (let index = Math.max(0, focused - 1); index <= Math.min(count - 1, focused + 1); index += 1) {
          indexes.add(index);
        }
      }
      return [...indexes].sort((left, right) => left - right);
    },
    [count, focused]
  );
  const virtualizer = useVirtualizer<HTMLDivElement, Element>({
    count,
    enabled: windowed,
    getScrollElement: () => scrollEl,
    estimateSize,
    getItemKey,
    overscan: RESULT_OVERSCAN,
    scrollMargin: margin,
    rangeExtractor,
    useFlushSync: false,
    initialRect,
    // A results box without a box yet (a hidden dock) windows against the window's height, never zero rows.
    observeElementRect: (instance, notify) =>
      observeElementRect(instance, (rect) =>
        notify(rect.height > 0 ? rect : { width: rect.width, height: window.innerHeight })
      ),
  });
  // The items start under the summary line: their offsets are measured from the box's top.
  useLayoutEffect(() => {
    const start = startRef.current;
    if (!windowed || !scrollEl || !start) return;
    const top = start.getBoundingClientRect().top - scrollEl.getBoundingClientRect().top + scrollEl.scrollTop;
    setMargin((current) => (Math.abs(current - top) > 0.5 ? top : current));
  });
  useLayoutEffect(() => {
    if (!windowed || !scrollEl) return undefined;
    const onFocusIn = (event: FocusEvent) => {
      const item = (event.target as Element | null)?.closest?.('[data-index]');
      const index = Number(item?.getAttribute('data-index'));
      if (item && scrollEl.contains(item) && Number.isInteger(index)) setFocused(index);
    };
    scrollEl.addEventListener('focusin', onFocusIn);
    return () => scrollEl.removeEventListener('focusin', onFocusIn);
  }, [scrollEl, windowed]);
  if (!windowed) return Array.from({ length: count }, (_, index) => renderItem(index));
  const items = virtualizer.getVirtualItems();
  const spacer = (key: string, height: number) => (
    <div key={key} ref={key === 'results-start' ? startRef : undefined} aria-hidden="true" style={{ height }} />
  );
  let end = items[0]?.start ?? margin;
  const nodes: ReactNode[] = [spacer('results-start', end - margin)];
  for (const item of items) {
    if (item.start > end) nodes.push(spacer(`gap:${item.key}`, item.start - end));
    nodes.push(renderItem(item.index, virtualizer.measureElement));
    end = item.end;
  }
  const trailing = margin + virtualizer.getTotalSize() - end;
  if (trailing > 0) nodes.push(spacer('results-end', trailing));
  return nodes;
}

/** A stable opener that does nothing while `pending`: the previous query's rows are not actionable (inert in a
 *  browser), and the rows are not drawn again when the next query starts. */
function usePendingGuard<Args extends unknown[]>(pending: boolean, open: (...args: Args) => void) {
  const latest = useRef({ pending, open });
  useLayoutEffect(() => {
    latest.current = { pending, open };
  });
  return useCallback((...args: Args) => {
    if (!latest.current.pending) latest.current.open(...args);
  }, []);
}

type NameEntry = { key: string; project: string; relPath: string; name: string; parent: string };

const SearchNameRows = memo(function SearchNameRows({
  entries,
  scrollEl,
  open,
}: {
  entries: readonly NameEntry[];
  scrollEl: HTMLDivElement | null;
  open(project: string, rel: string): void;
}) {
  const estimateSize = useCallback(() => NAME_ROW_ESTIMATE, []);
  const getItemKey = useCallback((index: number) => entries[index]?.key ?? String(index), [entries]);
  const renderItem = (index: number, measure?: MeasureItem) => {
    const entry = entries[index] as NameEntry;
    return (
      <button
        type="button"
        role="treeitem"
        className="workbench-search-name-row"
        key={entry.key}
        ref={measure}
        data-index={index}
        onPointerEnter={scheduleEditorPanePrefetch}
        onPointerLeave={cancelEditorPanePrefetch}
        onFocus={scheduleEditorPanePrefetch}
        onClick={() => open(entry.project, entry.relPath)}
      >
        <SetiFileIcon name={entry.name} />
        <b>{entry.name}</b>
        <small>{entry.parent}</small>
      </button>
    );
  };
  return (
    <WindowedResults
      scrollEl={scrollEl}
      count={entries.length}
      estimateSize={estimateSize}
      getItemKey={getItemKey}
      renderItem={renderItem}
    />
  );
});

const SearchNameResultList = memo(function SearchNameResultList({
  results,
  pending,
  onOpenFile,
}: {
  results: SearchNameResults;
  /** The next query is being read: these rows are the previous query's. */
  pending: boolean;
  onOpenFile?(project: string, rel: string, mode?: 'preview' | 'pinned'): void;
}) {
  // State, not a ref: the rows' window attaches to the box once it is mounted, after their own first layout.
  const [scrollEl, setScrollEl] = useState<HTMLDivElement | null>(null);
  const entries = useMemo(
    () =>
      results.flatMap(({ project, paths }) =>
        paths.map((relPath) => ({ key: `${project}:${relPath}`, project, relPath, ...splitRelPath(relPath) }))
      ),
    [results]
  );
  const open = usePendingGuard(pending, (project: string, rel: string) => onOpenFile?.(project, rel, 'preview'));
  const limitHit = results.some((result) => result.limitHit);
  if (entries.length === 0)
    return (
      <p className="utility-dock-empty mx-empty-state" ref={emptyStateHost}>
        {t('No matching files.')}
      </p>
    );
  return (
    <div
      ref={setScrollEl}
      className="workbench-search-results"
      role="tree"
      aria-label={t('File name results')}
      data-pending={pending || undefined}
      aria-busy={pending || undefined}
      inert={pending}
    >
      <p className="workbench-search-summary">
        {entries.length === 1 ? t('1 file') : t('{{count}} files', { count: entries.length })}
      </p>
      <SearchNameRows entries={entries} scrollEl={scrollEl} open={open} />
      {limitHit && <p className="utility-dock-empty">{t('Result limit reached.')}</p>}
    </div>
  );
});

type ContentEntry = {
  key: string;
  project: string;
  file: DesktopWorkspaceTextFileResult;
  limitHit: boolean;
  name: string;
  parent: string;
};

const SearchContentFiles = memo(function SearchContentFiles({
  entries,
  scrollEl,
  open,
}: {
  entries: readonly ContentEntry[];
  scrollEl: HTMLDivElement | null;
  open(project: string, rel: string, line: number): void;
}) {
  // Held by file: a file folded by the reader stays folded when the window mounts it again.
  const [folded, setFolded] = useState<ReadonlySet<string>>(() => new Set());
  const estimateSize = useCallback(
    (index: number) => {
      const entry = entries[index];
      if (!entry || folded.has(entry.key)) return FILE_SUMMARY_ESTIMATE;
      return FILE_SUMMARY_ESTIMATE + entry.file.matches.length * MATCH_ROW_ESTIMATE;
    },
    [entries, folded]
  );
  const getItemKey = useCallback((index: number) => entries[index]?.key ?? String(index), [entries]);
  const renderItem = (index: number, measure?: MeasureItem) => {
    const { key, project, file, limitHit, name, parent } = entries[index] as ContentEntry;
    return (
      <details
        open={!folded.has(key)}
        className="workbench-search-file"
        key={key}
        ref={measure}
        data-index={index}
        onToggle={(event) => {
          const shown = event.currentTarget.open;
          setFolded((current) => {
            if (current.has(key) !== shown) return current;
            const next = new Set(current);
            if (shown) next.delete(key);
            else next.add(key);
            return next;
          });
        }}
      >
        <summary>
          <SetiFileIcon name={name} />
          <b>{name}</b>
          <small>{parent}</small>
          <i>{file.matches.length}</i>
        </summary>
        {file.matches.map((match, matchIndex) => (
          <button
            type="button"
            role="treeitem"
            // biome-ignore lint/suspicious/noArrayIndexKey: match list is positional and never reorders; index disambiguates identical line:column
            key={`${match.line}:${match.column}:${matchIndex}`}
            onPointerEnter={scheduleEditorPanePrefetch}
            onPointerLeave={cancelEditorPanePrefetch}
            onFocus={scheduleEditorPanePrefetch}
            onClick={() => open(project, file.relPath, match.line)}
          >
            <span>{match.line}</span>
            <code>{match.preview || match.matchText}</code>
          </button>
        ))}
        {limitHit && <p className="utility-dock-empty">{t('Result limit reached.')}</p>}
      </details>
    );
  };
  return (
    <WindowedResults
      scrollEl={scrollEl}
      count={entries.length}
      estimateSize={estimateSize}
      getItemKey={getItemKey}
      renderItem={renderItem}
    />
  );
});

const SearchContentResultList = memo(function SearchContentResultList({
  results,
  pending,
  onOpenFile,
  onOpenFileAt,
}: {
  results: SearchContentResults;
  /** The next query is being read: these rows are the previous query's. */
  pending: boolean;
  onOpenFile?(project: string, rel: string, mode?: 'preview' | 'pinned'): void;
  onOpenFileAt?(project: string, rel: string, line?: number): void;
}) {
  // State, not a ref: the rows' window attaches to the box once it is mounted, after their own first layout.
  const [scrollEl, setScrollEl] = useState<HTMLDivElement | null>(null);
  const entries = useMemo(
    () =>
      results.flatMap(({ project, files, limitHit }) =>
        files.map((file) => ({
          key: `${project}:${file.relPath}`,
          project,
          file,
          limitHit,
          ...splitRelPath(file.relPath),
        }))
      ),
    [results]
  );
  const open = usePendingGuard(pending, (project: string, rel: string, line: number) => {
    if (onOpenFileAt) onOpenFileAt(project, rel, line);
    else onOpenFile?.(project, rel, 'preview');
  });
  const totalMatches = results.reduce((sum, result) => sum + result.matchCount, 0);
  if (results.length === 0)
    return (
      <p className="utility-dock-empty mx-empty-state" ref={emptyStateHost}>
        {t('No results found.')}
      </p>
    );
  return (
    <div
      ref={setScrollEl}
      className="workbench-search-results"
      role="tree"
      aria-label={t('Search results')}
      data-pending={pending || undefined}
      aria-busy={pending || undefined}
      inert={pending}
    >
      <p className="workbench-search-summary">
        {totalMatches === 1 ? t('1 result') : t('{{count}} results', { count: totalMatches })}
      </p>
      <SearchContentFiles entries={entries} scrollEl={scrollEl} open={open} />
    </div>
  );
});

/** Dock Search view: name/contents search over the project, or its file tree when idle. */
export const SearchPane = memo(function SearchPane({
  projectPath,
  gitStatus,
  active,
  activeFileKey = '',
  onOpenFile,
  onOpenFileAt,
  onRenameEntry,
  onMoveEntry,
  headerActionSlot = null,
}: {
  projectPath: string;
  gitStatus: DesktopGitStatus | null;
  active: boolean;
  /** The editor tab the tree reveals (`file:<project>:<rel>`). */
  activeFileKey?: string;
  onOpenFile?(project: string, rel: string, mode?: 'preview' | 'pinned'): void;
  onOpenFileAt?(project: string, rel: string, line?: number): void;
  onRenameEntry?(projectPath: string, relPath: string, newName: string): Promise<void>;
  onMoveEntry?(projectPath: string, relPath: string, targetDirRel: string): Promise<void>;
  /** The panel title row's action slot. With it, the tree's actions ride the
   *  title row and the Names/Contents tabs keep the full width in both modes
   *  — sharing their row, the tabs narrowed only while the tree showed. */
  headerActionSlot?: HTMLElement | null;
}) {
  // The tree's New File / New Folder / Refresh / Collapse All actions portal
  // into the title row, or into the mode row where no title row is shown.
  const [explorerActions, setExplorerActions] = useState<HTMLDivElement | null>(null);
  const { folders, query, setQuery, searchMode, setSearchMode, searchInputRef, settled, pending } = useWorkspaceSearch(
    projectPath,
    active
  );
  const contentsMode = searchMode === 'contents';
  // The previous query's rows go inert while the next is read: focus on one of
  // them returns to the field, so Enter can never open a stale result.
  const explorerRef = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    if (!pending) return;
    const results = explorerRef.current?.querySelector('.workbench-search-results');
    if (results?.contains(document.activeElement)) searchInputRef.current?.focus({ preventScroll: true });
  }, [pending, searchInputRef]);
  const renderBody = () => {
    // The newest finished search stays up while the next one is read (the
    // idle body before the first): no placeholder frame, no empty frame.
    if (settled) {
      if (settled.error) return <ErrorNotice error={settled.error} role="status" />;
      return settled.mode === 'contents' ? (
        <SearchContentResultList
          results={settled.contents}
          pending={pending}
          onOpenFile={onOpenFile}
          onOpenFileAt={onOpenFileAt}
        />
      ) : (
        <SearchNameResultList results={settled.names} pending={pending} onOpenFile={onOpenFile} />
      );
    }
    if (contentsMode) {
      return (
        <p className="utility-dock-empty mx-empty-state" ref={emptyStateHost}>
          {folders.length === 0 ? t('Open a project to search files.') : t('Search project files by name or contents.')}
        </p>
      );
    }
    if (folders.length === 0)
      return (
        <p className="utility-dock-empty mx-empty-state" ref={emptyStateHost}>
          {t('Open a project to browse its files.')}
        </p>
      );
    return (
      <FilesRootPane
        projectPath={projectPath}
        gitStatus={gitStatus}
        changed={EMPTY_CHANGED_FILES}
        activeFileKey={activeFileKey}
        active={active}
        readinessKey={`search-files:${projectPath}`}
        onReadyChange={ignoreFilesReadyChange}
        onOpenFile={onOpenFile}
        onRenameEntry={onRenameEntry}
        onMoveEntry={onMoveEntry}
        headerSlot={headerActionSlot ?? explorerActions}
      />
    );
  };
  return (
    <div className="workbench-explorer" ref={explorerRef} aria-busy={pending || undefined}>
      <span className="sr-only" role="status">
        {pending ? t('Searching…') : ''}
      </span>
      {/* Workspace open/add/save toolbar removed on purpose: Mixdog exposes
        ONE Project concept — no multi-root workspace UI (Project has no
        worktree isolation, so mixing the two confused). */}
      <div className="workbench-explorer-search">
        <label className="workbench-search-input">
          <Search size={14} aria-hidden="true" />
          <input
            ref={searchInputRef}
            value={query}
            onChange={(event) => setQuery(event.currentTarget.value)}
            placeholder={contentsMode ? t('Search text') : t('Search files')}
            aria-label={contentsMode ? t('Search text in project files') : t('Search project files by name')}
          />
          {query && (
            <button type="button" aria-label={t('Clear search')} onClick={() => setQuery('')}>
              <X size={14} aria-hidden="true" />
            </button>
          )}
        </label>
        <div className="workbench-search-mode-row">
          <div className="workbench-search-mode" role="tablist" aria-label={t('Search mode')}>
            <button type="button" role="tab" aria-selected={!contentsMode} onClick={() => setSearchMode('names')}>
              {t('Names')}
            </button>
            <button type="button" role="tab" aria-selected={contentsMode} onClick={() => setSearchMode('contents')}>
              {t('Contents')}
            </button>
          </div>
          {!headerActionSlot && <div className="workbench-explorer-actions" ref={setExplorerActions} />}
        </div>
      </div>
      {renderBody()}
    </div>
  );
});

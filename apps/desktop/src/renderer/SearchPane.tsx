import { Search, X } from 'lucide-react';
import { memo, useCallback, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { DesktopGitStatus, DesktopWorkspaceTextFileResult } from '../shared/contract';
import { ErrorNotice } from './ErrorNotice';
import { FilesRootPane, SetiFileIcon } from './ExplorerTree';
import { t } from './i18n';
import { cancelEditorPanePrefetch, scheduleEditorPanePrefetch } from './lazy-widgets';
import { useWorkspaceSearch, type SearchContentResults, type SearchNameResults } from './use-workspace-search';
import { emptyStateHost } from './empty-state-host';
import { type MeasureItem, WindowedResults } from './windowed-results';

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

const NAME_ROW_ESTIMATE = 31;
const FILE_SUMMARY_ESTIMATE = 29;
const MATCH_ROW_ESTIMATE = 24;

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
   *  title row and the Names/Contents tabs keep the full width in both modes. */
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
      if (settled.error) return <ErrorNotice error={settled.error} role="status" alone />;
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

import { ArrowUpRight, Undo2 } from 'lucide-react';
import { t } from './i18n';
import { sessionDiffRowOpenPath, type SessionDiffRow } from './session-diff-model';
import { rowListIndex } from './session-diff-row-index';
import { DiffStats } from './diff-stats';
import { changedFilesLabel } from './source-control-support';
import { SetiFileIcon } from './SetiFileIcon';
import { fileBaseName } from './text-format';
import { middleTruncatedDirectory } from './turn-changes-model';

/** A path outside the workspace (drive letter or leading slash) shows its
 *  name only, like an outside-the-project row. */
function isAbsoluteChangePath(path: string): boolean {
  return /^(?:[A-Za-z]:)?[\\/]/.test(path);
}

/** The file still being read for the request that opened the pane. */
function PendingFileScope({ path }: { path: string }) {
  const directory = isAbsoluteChangePath(path) ? '' : middleTruncatedDirectory(path);
  return (
    <span className="session-diff-summary session-diff-scope session-diff-file-scope" title={path}>
      <SetiFileIcon name={fileBaseName(path)} className="session-diff-row-icon" />
      {directory && <span className="session-diff-row-dir">{directory}/</span>}
      <span className="session-diff-count">{fileBaseName(path)}</span>
    </span>
  );
}

/** A file's tab names that file (folder, name, counts) with its open and undo. */
function FocusFileScope({
  row,
  onOpenFile,
  canRevert,
  onRevert,
}: {
  row: SessionDiffRow;
  onOpenFile?(path: string): void;
  canRevert: boolean;
  onRevert(): void;
}) {
  const directory = row.outside ? '' : middleTruncatedDirectory(row.path);
  const openPath = sessionDiffRowOpenPath(row);
  const openLabel = openPath === null ? t('Deleted files cannot be opened') : t('Open file in tab');
  return (
    <>
      <span className="session-diff-summary session-diff-scope session-diff-file-scope" title={row.path}>
        <SetiFileIcon name={fileBaseName(row.path)} className="session-diff-row-icon" />
        {directory && <span className="session-diff-row-dir">{directory}/</span>}
        <span className="session-diff-count">{fileBaseName(row.path)}</span>
        <DiffStats additions={row.additions} deletions={row.deletions} />
      </span>
      {onOpenFile && (
        <button
          type="button"
          className="browser-pane-nav-button session-diff-open"
          aria-label={openLabel}
          data-tooltip={openLabel}
          disabled={openPath === null}
          onClick={() => openPath !== null && onOpenFile(openPath)}
        >
          <ArrowUpRight size={15} aria-hidden="true" />
        </button>
      )}
      <button
        type="button"
        className="browser-pane-nav-button session-diff-revert"
        aria-label={t('Revert {{file}}', { file: row.path })}
        data-tooltip={t('Revert {{file}}', { file: row.path })}
        disabled={!canRevert}
        onClick={onRevert}
      >
        <Undo2 size={15} aria-hidden="true" />
      </button>
    </>
  );
}

/** The Changes panel's totals after the base picker ("+12 −4"); the file
 *  count rides the tooltip and the Changes tab's title. */
function ChangesScope({
  rows,
  unlistedCount,
  showCount,
}: {
  rows: readonly SessionDiffRow[];
  unlistedCount: number;
  showCount: boolean;
}) {
  // Summed when the list was adopted (its shared index).
  const { additions, deletions } = rowListIndex(rows);
  return (
    <span
      className="session-diff-summary session-diff-scope"
      title={showCount ? changesCountLabel(rows, unlistedCount) : undefined}
    >
      {showCount && <DiffStats additions={additions} deletions={deletions} />}
    </span>
  );
}

/** "3 files changed" (a capped list: "1000 of 200000 changed files"). */
function changesCountLabel(rows: readonly SessionDiffRow[], unlistedCount: number): string {
  if (unlistedCount) return changedFilesLabel(rows.length + unlistedCount, rows.length);
  return rows.length === 1 ? t('1 file changed') : t('{{count}} files changed', { count: rows.length });
}

/** The Changes tab's tooltip: "Changes — Files 3 · +12 −4" once counted. */
export function changesTabTitle(rows: readonly SessionDiffRow[], unlistedCount: number, showCount: boolean): string {
  if (!showCount) return t('Changes');
  const { additions, deletions } = rowListIndex(rows);
  const files = t('Files {{count}}', { count: rows.length + unlistedCount });
  return `${t('Changes')} — ${files} · +${additions} −${deletions}`;
}

/** The body's first line belongs to the panel: the file being read, the
 *  selected file, or every file's totals. */
export function SessionDiffScope({
  pendingPath,
  focusRow,
  rows,
  unlistedCount,
  showCount,
  onOpenFile,
  canRevertPath,
  onRevert,
}: {
  pendingPath: string;
  focusRow: SessionDiffRow | null;
  rows: readonly SessionDiffRow[];
  /** Untracked files the Git source counted but did not list in `rows`. */
  unlistedCount: number;
  showCount: boolean;
  onOpenFile?(path: string): void;
  canRevertPath(path: string): boolean;
  onRevert(path: string): void;
}) {
  if (pendingPath) return <PendingFileScope path={pendingPath} />;
  if (focusRow) {
    return (
      <FocusFileScope
        row={focusRow}
        onOpenFile={onOpenFile}
        canRevert={canRevertPath(focusRow.path)}
        onRevert={() => onRevert(focusRow.path)}
      />
    );
  }
  return <ChangesScope rows={rows} unlistedCount={unlistedCount} showCount={showCount} />;
}

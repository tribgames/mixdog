import { FileDiff, X } from 'lucide-react';
import { useRef } from 'react';
import { t } from './i18n';
import { ScmContextMenu } from './ScmContextMenu';
import { tabCloseItems, useTabMenu } from './tab-close-menu';
import { markTabStripFades, scrollTabStripByWheel, useTabStripFades } from './tab-strip-fades';
import { fileBaseName } from './text-format';

/** A file tab of the strip: the file it names, by an id of its own (a diff row is one). */
type SessionDiffTab = { id: string; path: string };

/** The Changes tab in the tab menu; no file has an empty path. */
const CHANGES_TAB = '';

/** The header's tab strip, like the browser's and terminal's. The Changes
 *  panel and the file-diff panel never share it: the list shows its one
 *  "Changes" tab, a file's diff shows only the file-diff tabs. */
export function SessionDiffTabStrip({
  pendingPath,
  fileMode,
  showChanges,
  changesTitle,
  focusRow,
  tabRows,
  onShowAllFiles,
  onCloseChanges,
  onOpenDiffTab,
  onCloseDiffTabs,
}: {
  /** The file being read for the request that opened the pane ('' = none). */
  pendingPath: string;
  /** A file's diff shows (or is being read): its tabs, not "Changes". */
  fileMode: boolean;
  /** The list is open (its tab was not closed). */
  showChanges: boolean;
  /** The Changes tab's tooltip (its totals). */
  changesTitle?: string;
  /** The selected file tab; null: Changes (or the pending file) is selected. */
  focusRow: SessionDiffTab | null;
  tabRows: readonly SessionDiffTab[];
  onShowAllFiles(): void;
  onCloseChanges(): void;
  onOpenDiffTab(path: string): void;
  /** `show` is the tab to select when the selected one is among `paths`. */
  onCloseDiffTabs(paths: readonly string[], show?: string): void;
}) {
  const strip = useRef<HTMLDivElement | null>(null);
  useTabStripFades(
    strip,
    [pendingPath, fileMode ? '' : 'changes', focusRow?.id ?? '', ...tabRows.map((row) => row.id)].join('|')
  );
  const changesShown = !fileMode && showChanges;
  const ids = changesShown ? [CHANGES_TAB] : tabRows.map((row) => row.path);
  const { menu, closeMenu, tabMenuProps } = useTabMenu(ids);
  const list = (
    // While a file is read the list is busy: its placeholder cell is not a
    // tab, so assistive technology hears the loading state, not a dead tab.
    <div
      ref={strip}
      className="browser-tab-list session-diff-tabs"
      role="tablist"
      aria-label={t('Files')}
      aria-busy={pendingPath ? true : undefined}
      onScroll={(event) => markTabStripFades(event.currentTarget)}
      onWheel={scrollTabStripByWheel}
    >
      {pendingPath && (
        <div
          className="browser-tab is-active"
          data-session-diff-tab={pendingPath}
          data-pending="true"
          aria-hidden="true"
        >
          <span className="browser-tab-select" title={pendingPath}>
            <FileDiff size={16} aria-hidden="true" />
            <span>{fileBaseName(pendingPath)}</span>
          </span>
        </div>
      )}
      {changesShown && (
        <div
          className="browser-tab is-active"
          data-session-diff-changes-tab=""
          {...tabMenuProps(CHANGES_TAB, t('Changes'))}
        >
          <button
            type="button"
            role="tab"
            aria-selected="true"
            className="browser-tab-select"
            title={changesTitle ?? t('Changes')}
            onClick={onShowAllFiles}
          >
            <FileDiff size={16} aria-hidden="true" />
            <span>{t('Changes')}</span>
          </button>
          <button
            type="button"
            className="browser-tab-close"
            aria-label={`${t('Close tab')}: ${t('Changes')}`}
            onClick={onCloseChanges}
          >
            <X size={14} aria-hidden="true" />
          </button>
        </div>
      )}
      {fileMode &&
        tabRows.map((row) => (
          <div
            key={row.id}
            className={`browser-tab${row.id === focusRow?.id ? ' is-active' : ''}`}
            data-session-diff-tab={row.path}
            {...tabMenuProps(row.path, fileBaseName(row.path))}
          >
            <button
              type="button"
              role="tab"
              aria-selected={row.id === focusRow?.id}
              className="browser-tab-select"
              title={row.path}
              onClick={() => onOpenDiffTab(row.path)}
            >
              <FileDiff size={16} aria-hidden="true" />
              <span>{fileBaseName(row.path)}</span>
            </button>
            <button
              type="button"
              className="browser-tab-close"
              aria-label={`${t('Close tab')}: ${fileBaseName(row.path)}`}
              onClick={() => onCloseDiffTabs([row.path])}
            >
              <X size={14} aria-hidden="true" />
            </button>
          </div>
        ))}
    </div>
  );
  return (
    <>
      {list}
      <ScmContextMenu
        state={
          menu && {
            ...menu,
            items: tabCloseItems({ ids, id: menu.id, activeId: focusRow?.path }, (closing, show) =>
              changesShown ? onCloseChanges() : onCloseDiffTabs(closing, show)
            ),
          }
        }
        onClose={closeMenu}
      />
    </>
  );
}

import { GitCompare } from 'lucide-react';
import { useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import type { DockAction } from './pane-dock-chrome';
import { SESSION_DIFF_STYLE_KEY } from './desktop-types';
import { diffModeActions, useDiffViewState, type DiffViewState } from './diff-header-controls';
import { t } from './i18n';
import { InitialSurface } from './InitialSurface';
import { OpenSelect } from './OpenSelect';
import {
  SESSION_CHANGES_SOURCES,
  sessionChangesEmptyText,
  sessionChangesSourceLabel,
  publishPaneSelection,
  resolveSelectedRow,
  useSessionChangePatches,
  useSessionChangesSource,
  type SessionChangesSource,
} from './session-changes-store';
import {
  SessionDiffFrame,
  SessionDiffHeader,
  SessionDiffLeadLine,
  sessionDiffFileExternal,
  sessionDiffListExternal,
  sessionDiffMenuActions,
  sessionDiffStatus,
} from './session-diff-chrome';
import { closeSessionDiffTurn, useSessionDiffTurnLifetime, useSessionDiffTurnTarget } from './session-diff-focus';
import { gitRowOpenPath, sessionDiffRowOpenPath, type SessionDiffRow } from './session-diff-model';
import { changesTabTitle, SessionDiffScope } from './session-diff-scope';
import { fileBaseName } from './text-format';
import { SessionDiffStack } from './session-diff-section';
import { SessionDiffTabStrip } from './session-diff-tab-strip';
import { SessionDiffTurnView } from './SessionDiffTurnView';
import { fileHeaderToggle, useSessionDiffCollapse } from './use-session-diff-collapse';
import { useSessionDiffRequests } from './use-session-diff-requests';
import { useSessionDiffRevert } from './use-session-diff-revert';
import { useSessionDiffRows } from './use-session-diff-rows';
import { sessionDiffTabView, useSessionDiffTabs, type SessionDiffFileTabs } from './use-session-diff-tabs';
import { emptyStateHost } from './empty-state-host';

const NO_ROWS: readonly SessionDiffRow[] = [];

/** A Git root's Changes source picker (the composer chip follows it too). */
function SessionChangesSourceSelect({
  source,
  base,
  onChange,
}: {
  source: SessionChangesSource;
  base: string;
  onChange(source: SessionChangesSource): void;
}) {
  return (
    <OpenSelect
      className="session-diff-source-select"
      ariaLabel={t('Changes source')}
      value={source}
      tooltip={base ? t('Compared with {{base}}', { base }) : undefined}
      options={SESSION_CHANGES_SOURCES.map((value) => ({
        value,
        label: sessionChangesSourceLabel(value),
        // The last turn stands apart from Git's sources.
        separatorBefore: value === 'branch',
      }))}
      onChange={(value) => onChange(value as SessionChangesSource)}
    />
  );
}

/** The same pick as a ⋯ item: the current base as its detail, the sources as its submenu. */
function sessionChangesBaseAction(
  source: SessionChangesSource,
  onChange: (source: SessionChangesSource) => void
): DockAction {
  return {
    id: 'changes-base',
    label: t('Comparison base'),
    icon: GitCompare,
    detail: sessionChangesSourceLabel(source),
    submenu: SESSION_CHANGES_SOURCES.map((value) => ({
      id: `changes-base-${value}`,
      label: sessionChangesSourceLabel(value),
      checked: value === source,
      separatorBefore: value === 'branch',
      onSelect: () => onChange(value),
    })),
    onSelect() {},
  };
}

type SessionDiffPaneProps = {
  sessionId: string;
  active: boolean;
  /** The session's project folder: transcript paths under it become relative. */
  cwd?: string;
  /** Closes the host dock; the close button is absent without it. */
  onClose?(): void;
  /** Opens a changed file (a project-relative or absolute path) as a tab of this side panel. */
  onOpenFile?(path: string): void;
  /** The panel's open side file tabs: closing the last Changes or file-diff tab falls back to them. */
  fileTabs?: SessionDiffFileTabs;
  /** The host mounts `DiffHeaderControls` itself: hide the in-pane header. */
  headerControlsExternal?: boolean;
  /** The host's Unified/Split + filter state (the pane keeps its own otherwise). */
  viewState?: DiffViewState;
  /** The pane (dock) this view lives in: while mounted, its capped-set pick
   *  is published under this key for the entries that open it. */
  paneKey?: string;
};

/** The session's changes: its Changes source, or one turn's own changes while
 *  a turn's target stands (a turn changes card, a tool call's diff link). The
 *  two views hold separate state; the source's stays as it was behind a turn. */
export function SessionDiffPane(props: SessionDiffPaneProps) {
  const { sessionId, active } = props;
  const ownViewState = useDiffViewState(SESSION_DIFF_STYLE_KEY);
  const viewState = props.viewState ?? ownViewState;
  const turn = useSessionDiffTurnTarget(active ? sessionId : '');
  const source = useSessionChangesSource();
  useSessionDiffTurnLifetime(sessionId, active);
  // Picking another source asks for that source: it ends the turn too.
  const shownSource = useRef(source);
  useEffect(() => {
    if (shownSource.current === source) return;
    shownSource.current = source;
    closeSessionDiffTurn(sessionId);
  }, [sessionId, source]);
  return (
    <>
      <SessionDiffSource {...props} viewState={viewState} covered={turn !== null} />
      {turn && (
        <SessionDiffTurnView
          key={turn.checkpointId}
          target={turn}
          cwd={props.cwd}
          headerControlsExternal={props.headerControlsExternal}
          viewState={viewState}
          onClose={props.onClose}
          onOpenFile={props.onOpenFile}
        />
      )}
    </>
  );
}

function SessionDiffSource({
  sessionId,
  active,
  paneKey,
  fileTabs,
  headerControlsExternal,
  viewState,
  covered,
  onClose,
  cwd,
  onOpenFile: openPath,
}: SessionDiffPaneProps & {
  viewState: DiffViewState;
  /** A turn's view stands in front: this one keeps its tabs, picks and folds, reads nothing and draws nothing. */
  covered: boolean;
}) {
  const { viewMode, onViewModeChange, splitAvailable } = viewState;
  const reading = active && !covered;
  const {
    turnReviewKey,
    busy,
    ready,
    unsupported,
    loading,
    error,
    refresh,
    adoptions,
    rows,
    diff,
    repository,
    source,
    setSource,
    base,
    root,
    untrackedOmitted,
  } = useSessionDiffRows(sessionId, reading, cwd);
  // Git rows are repository-root-relative; the host opens project paths.
  const onOpenFile = useMemo(
    () =>
      openPath && repository && root ? (path: string) => openPath(gitRowOpenPath(root, cwd ?? '', path)) : openPath,
    [openPath, repository, root, cwd]
  );

  // Every changed file is one section of a single scroll; the island's files
  // segment scrolls to the top and a turn card's file to that file's section.
  const [revertError, setRevertError] = useState('');
  // A capped set draws one file: the one picked by its header (default: first).
  const [selectedPath, setSelectedPath] = useState('');
  // The pick is the pane's own; the intents that open this pane only read a copy.
  useEffect(
    () => (paneKey ? publishPaneSelection(paneKey, sessionId, selectedPath) : undefined),
    [paneKey, sessionId, selectedPath]
  );
  const bodyRef = useRef<HTMLDivElement | null>(null);
  const { isFolded, toggleCollapsed, expandRow, resetCollapsed, collapseActions } = useSessionDiffCollapse(rows);
  const tabs = useSessionDiffTabs({
    sessionId,
    active,
    bodyRef,
    fileTabs,
    onClose,
    onSessionChange: () => {
      setRevertError('');
      setSelectedPath('');
      resetCollapsed();
    },
  });
  const fileRequest = useSessionDiffRequests({
    sessionId,
    active,
    rows,
    ready,
    error,
    refresh,
    adoptions,
    expandRow,
    showAllFiles: tabs.showAllFiles,
    openDiffTab: tabs.openDiffTab,
    setChangesOpen: tabs.setChangesOpen,
  });
  const { canRevertPath, revertFile } = useSessionDiffRevert({
    sessionId,
    active: reading,
    busy,
    reviewKey: turnReviewKey,
    refresh,
    setRevertError,
  });

  // The ONE header row renders in every state (no session, loading, error,
  // unsupported, empty, files) so close/expand are always reachable.
  const showCount = Boolean(sessionId) && !error && !unsupported && ready;
  const { focusRow, tabRows, awaitingFile, showChanges, pendingPath, visibleRows } = sessionDiffTabView({
    rows,
    diffTabs: tabs.diffTabs,
    focusPath: tabs.focusPath,
    changesOpen: tabs.changesOpen,
    fileRequest,
    otherSurfaceTabs: tabs.otherSurfaceTabs,
  });
  // A turn's view opens over the source's list: that is what leaving it shows.
  // biome-ignore lint/correctness/useExhaustiveDependencies: once per turn view; the tab action is read at that moment
  useLayoutEffect(() => {
    if (covered) tabs.showAllFiles();
  }, [covered]);
  // Git rows list counts only; the files drawn open read their own patch —
  // one over the render limit only once the user asks to see it anyway.
  const selectedRow = resolveSelectedRow(visibleRows, focusRow, selectedPath);
  const { withPatch, capped } = useSessionChangePatches({
    cwd,
    sessionId,
    diff,
    rows: covered ? NO_ROWS : visibleRows,
    selectedId: selectedRow?.id ?? '',
  });
  if (covered) return null;
  const onToggleFile = fileHeaderToggle({
    capped,
    rows: visibleRows,
    selectedRow,
    toggleCollapsed,
    expandRow,
    select: setSelectedPath,
  });
  // The Changes panel (the list) and the file-diff panel never share a strip.
  const fileMode = Boolean(pendingPath) || focusRow !== null;
  const tabStrip = (
    <SessionDiffTabStrip
      pendingPath={pendingPath}
      fileMode={fileMode}
      showChanges={showChanges}
      changesTitle={changesTabTitle(rows, untrackedOmitted, showCount)}
      focusRow={focusRow}
      tabRows={tabRows}
      onShowAllFiles={tabs.showAllFiles}
      onCloseChanges={tabs.closeChanges}
      onOpenDiffTab={tabs.openDiffTab}
      onCloseDiffTabs={(paths, show) =>
        tabs.closeDiffTabs(
          paths,
          tabRows.map((row) => row.path),
          focusRow?.path,
          show
        )
      }
    />
  );
  const sourceSelect = repository && <SessionChangesSourceSelect source={source} base={base} onChange={setSource} />;
  const scope = (
    <SessionDiffScope
      pendingPath={pendingPath}
      focusRow={focusRow}
      rows={rows}
      unlistedCount={untrackedOmitted}
      showCount={showCount}
      onOpenFile={onOpenFile}
      canRevertPath={canRevertPath}
      onRevert={revertFile}
    />
  );
  const leadLine = (
    <SessionDiffLeadLine fileMode={fileMode}>
      {!fileMode && sourceSelect}
      {!fileMode && sourceSelect && showCount && (
        <span className="session-diff-summary-dot" aria-hidden="true">
          ·
        </span>
      )}
      {scope}
    </SessionDiffLeadLine>
  );
  const focusOpenPath = focusRow ? sessionDiffRowOpenPath(focusRow) : null;
  const focusProjectPath =
    focusOpenPath === null ? null : repository && root ? gitRowOpenPath(root, cwd ?? '', focusOpenPath) : focusOpenPath;
  const header = !headerControlsExternal && (
    <SessionDiffHeader
      tabStrip={tabStrip}
      external={fileMode ? sessionDiffFileExternal(sessionId, cwd, focusProjectPath) : sessionDiffListExternal()}
      actions={sessionDiffMenuActions({
        file: fileMode
          ? {
              openLabel:
                focusRow && focusOpenPath === null ? t('Deleted files cannot be opened') : t('Open file in tab'),
              onOpen: onOpenFile && focusOpenPath !== null ? () => onOpenFile(focusOpenPath) : undefined,
              revertLabel: t('Revert {{file}}', { file: fileBaseName(focusRow?.path ?? pendingPath) }),
              onRevert: focusRow && canRevertPath(focusRow.path) ? () => revertFile(focusRow.path) : undefined,
            }
          : null,
        modeActions: diffModeActions(viewMode, onViewModeChange, splitAvailable),
        base: repository ? sessionChangesBaseAction(source, setSource) : undefined,
        refreshDisabled: !sessionId || loading,
        onRefresh: () => void refresh(true),
        collapseActions,
        onShowList: tabs.showAllFiles,
      })}
      onClose={onClose}
    />
  );

  const status = sessionDiffStatus(
    sessionId,
    { loading, ready, unsupported, error, failed: t("Couldn't read this session's changes.") },
    () => void refresh(true)
  );
  if (status) {
    return (
      <SessionDiffFrame>
        {header}
        {status}
      </SessionDiffFrame>
    );
  }
  let body: ReactNode;
  if (awaitingFile) body = <InitialSurface />;
  else if (rows.length === 0) {
    body = (
      <p className="utility-dock-empty mx-empty-state" ref={emptyStateHost}>
        {repository ? sessionChangesEmptyText(source) : t('No changes from this session.')}
      </p>
    );
  } else {
    // The list draws at once: a file whose patch is still being read shows
    // its header with "Loading diff…" until the patch lands.
    body = (
      <SessionDiffStack
        stackRef={bodyRef}
        rows={visibleRows}
        withPatch={withPatch}
        focusRow={focusRow}
        mode={viewMode}
        isFolded={isFolded}
        // Capped: every file but the selected one lists its header only.
        selectedRow={capped ? selectedRow : undefined}
        onToggle={onToggleFile}
        canRevertPath={canRevertPath}
        onRevert={revertFile}
        onOpenFile={onOpenFile}
        onShowDiff={tabs.openDiffTab}
      />
    );
  }
  return (
    <SessionDiffFrame>
      {header}
      {leadLine}
      {revertError && <p className="session-diff-notice">{revertError}</p>}
      {body}{' '}
    </SessionDiffFrame>
  );
}

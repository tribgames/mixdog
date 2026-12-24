import { ArrowUpRight, FileDiff, RefreshCw, Undo2 } from 'lucide-react';
import type { KeyboardEvent, ReactNode } from 'react';
import { emptyStateHost } from './empty-state-host';
import { ErrorNotice } from './ErrorNotice';
import { t } from './i18n';
import { InitialSurface } from './InitialSurface';
import { DockHeaderRow, type DockAction, type DockExternalOpen } from './pane-dock-chrome';
import { openEditorFileExternally } from './editor-external-file';
import { DesktopLoadingSurface } from './RendererRecovery';
import { isRemoteHostRenderer } from './remote-ui-projection';
import { isAbsolutePath } from './session-diff-model';
import { SessionDiffTabStrip } from './session-diff-tab-strip';

const noop = () => {};

/** Every state renders inside the same flex-column frame, so an empty, loading
 *  or failed pane centres its message on both axes exactly like the other
 *  dock panes. */
export function SessionDiffFrame({
  children,
  onKeyDown,
}: {
  children: ReactNode;
  onKeyDown?(event: KeyboardEvent<HTMLElement>): void;
}) {
  return (
    <section className="session-diff-pane" aria-label={t('Session diff')} onKeyDown={onKeyDown}>
      {children}
    </section>
  );
}

/** The Changes panel and the file-diff panel share this one header row: the
 *  panel's own tabs on the left (the one "Changes" tab, or the file-diff
 *  tabs), then external open, expand, ⋯ and close. The base, totals or the
 *  file's path open the body as its first line (`SessionDiffLeadLine`). */
export function SessionDiffHeader({
  tabStrip,
  external,
  actions,
  onClose,
}: {
  tabStrip: ReactNode;
  external: DockExternalOpen;
  actions: DockAction[];
  onClose?(): void;
}) {
  return (
    <DockHeaderRow
      className="session-diff-header"
      ariaLabel={t('Changes')}
      onClose={onClose}
      left={tabStrip}
      external={external}
      actions={actions}
    />
  );
}

/** Synchronous frame rendered while the lazy SessionDiffPane module loads:
 *  keeps the normal header row reachable and centres the spinner in the body. */
export function SessionDiffLoadingShell({
  headerControlsExternal = false,
  onClose,
}: {
  headerControlsExternal?: boolean;
  onClose?(): void;
}) {
  return (
    <SessionDiffFrame>
      {!headerControlsExternal && (
        <SessionDiffHeader
          tabStrip={
            <SessionDiffTabStrip
              pendingPath=""
              fileMode={false}
              showChanges
              focusRow={null}
              tabRows={[]}
              onShowAllFiles={noop}
              onCloseChanges={() => onClose?.()}
              onOpenDiffTab={noop}
              onCloseDiffTabs={noop}
            />
          }
          external={sessionDiffListExternal()}
          actions={[]}
          onClose={onClose}
        />
      )}
      <DesktopLoadingSurface className="session-diff-loading" label={t('Loading view…')} />
    </SessionDiffFrame>
  );
}

/** The body's first line: the base picker and totals on the Changes panel,
 *  the file (path, counts, open, revert) on the file-diff panel. */
export function SessionDiffLeadLine({ fileMode, children }: { fileMode: boolean; children: ReactNode }) {
  return <div className={fileMode ? 'session-diff-file-band' : 'session-diff-summary-line'}>{children}</div>;
}

/** The Changes panel's dimmed external open: only a file has an outside. */
export function sessionDiffListExternal(): DockExternalOpen {
  return { label: t('Open externally — choose a file first') };
}

/** A file's external open: its default app on the host, a download on a
 *  paired device. Dimmed while the file is read, deleted, or outside the
 *  session's folder. */
export function sessionDiffFileExternal(
  sessionId: string,
  cwd: string | undefined,
  /** The file relative to `cwd`; null when it cannot be opened. */
  path: string | null
): DockExternalOpen {
  const label = isRemoteHostRenderer() ? t('Download / Share') : t('Open in default app');
  if (!cwd || !path || isAbsolutePath(path)) return { label };
  return {
    label,
    onOpen: () => void openEditorFileExternally(cwd, path, undefined, sessionId, true),
  };
}

/** Groups of ⋯ items, a hairline before each group after the first. */
function menuGroups(...groups: DockAction[][]): DockAction[] {
  const items: DockAction[] = [];
  for (const group of groups) {
    if (group.length === 0) continue;
    const [first, ...rest] = group;
    items.push(items.length ? { ...first, separatorBefore: true } : first, ...rest);
  }
  return items;
}

/** The Changes / file-diff ⋯ menus. The Changes panel: base, refresh,
 *  Unified/Split, fold. A file: open, revert, Unified/Split, base, refresh and
 *  the way back to the list. */
export function sessionDiffMenuActions({
  file,
  modeActions,
  base,
  refreshDisabled,
  onRefresh,
  collapseActions,
  onShowList,
}: {
  /** The file-diff panel's file; null on the Changes panel. */
  file: {
    openLabel: string;
    onOpen?(): void;
    revertLabel: string;
    onRevert?(): void;
  } | null;
  modeActions: DockAction[];
  /** The comparison base as a submenu (Git sources only). */
  base?: DockAction;
  refreshDisabled: boolean;
  onRefresh(): void;
  collapseActions: DockAction[];
  /** "Changes list": back to the Changes panel. */
  onShowList(): void;
}): DockAction[] {
  const refresh: DockAction = {
    id: 'refresh',
    label: t('Refresh'),
    icon: RefreshCw,
    disabled: refreshDisabled,
    onSelect: onRefresh,
  };
  const baseGroup = [...(base ? [base] : []), refresh];
  if (!file) return menuGroups(baseGroup, modeActions, collapseActions);
  return menuGroups(
    [
      {
        id: 'open-file',
        label: file.openLabel,
        icon: ArrowUpRight,
        disabled: !file.onOpen,
        onSelect: () => file.onOpen?.(),
      },
      {
        id: 'revert-file',
        label: file.revertLabel,
        icon: Undo2,
        danger: true,
        disabled: !file.onRevert,
        onSelect: () => file.onRevert?.(),
      },
    ],
    modeActions,
    baseGroup,
    [{ id: 'changes-list', label: t('Changes list'), icon: FileDiff, onSelect: onShowList }]
  );
}

/** A pane without a diff to list shows only its state under the header;
 *  null once there is a diff to list. */
export function sessionDiffStatus(
  sessionId: string,
  {
    loading,
    ready,
    unsupported,
    error,
    failed,
  }: {
    loading: boolean;
    ready: boolean;
    unsupported: boolean;
    error: string;
    /** The read that failed, heading an unclassified cause. */
    failed: string;
  },
  onRetry: () => void
): ReactNode {
  if (!sessionId)
    return (
      <p className="utility-dock-empty mx-empty-state" ref={emptyStateHost}>
        {t('Open a session to view its diff.')}
      </p>
    );
  if (loading && !ready) return <InitialSurface />;
  if (error) return <ErrorNotice failed={failed} error={error} onRetry={onRetry} alone />;
  if (unsupported)
    return (
      <p className="utility-dock-empty mx-empty-state" ref={emptyStateHost}>
        {t('Session diff is unavailable.')}
      </p>
    );
  return null;
}

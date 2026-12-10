import { memo, startTransition, useCallback, useState } from 'react';
import { FilePlus, Folder, FolderPlus, ListCollapse, RefreshCw } from 'lucide-react';
import { DockHeaderRow, type DockAction } from './pane-dock-chrome';
import { FilesRootPane, type ExplorerControls } from './ExplorerTree';
import type { PaneSideDockFolder } from './pane-side-dock';
import { t } from './i18n';
import { useMobileRemoteSurface } from './mobile-surface';
import { displayProjectFolder } from './project-folder-label';
import { isRemoteHostRenderer } from './remote-ui-projection';
import { revealFileFromWindow } from './server-transfers';
import { isSshConnectionWindow } from './desktop-connection';

const NO_CHANGED_FILES = new Set<string>();
const ignoreReadyChange = () => {};

/** The folder a Files surface reveals, as an explorer reveal key. */
export function paneDockFolderRevealKey(folder: Pick<PaneSideDockFolder, 'project' | 'rel'>): string {
  return folder.rel ? `file:${folder.project}:${folder.rel}` : '';
}

export const PaneDockFilesSurface = memo(function PaneDockFilesSurface({
  folder,
  active,
  onOpenFile,
  onRenameEntry,
  onMoveEntry,
  onClose,
}: {
  folder: PaneSideDockFolder;
  active: boolean;
  onOpenFile(project: string, rel: string, mode?: 'preview' | 'pinned'): void;
  onRenameEntry?(projectPath: string, relPath: string, newName: string): Promise<void>;
  onMoveEntry?(projectPath: string, relPath: string, targetDirRel: string): Promise<void>;
  onClose(): void;
}) {
  const [controls, setControls] = useState<ExplorerControls | null>(null);
  // Only the phone honours the tree's pinned opens (a touch tap pins); the PC
  // dock keeps opening every tree file under the Link preview rule.
  const phone = useMobileRemoteSurface();
  // The phone's open is a transition: the row's tap paints at once, and the
  // editor surface (its text cover first) commits right after.
  const openTreeFile = useCallback(
    (project: string, rel: string, mode?: 'preview' | 'pinned') =>
      phone ? startTransition(() => onOpenFile(project, rel, mode)) : onOpenFile(project, rel),
    [phone, onOpenFile]
  );
  const label = folder.rel ? displayProjectFolder(folder.rel) : displayProjectFolder(folder.project);
  const actions: DockAction[] = [
    {
      id: 'new-file',
      label: t('New File…'),
      icon: FilePlus,
      onSelect: () => controls?.newFile(),
    },
    {
      id: 'new-folder',
      label: t('New Folder…'),
      icon: FolderPlus,
      onSelect: () => controls?.newFolder(),
    },
    {
      id: 'collapse-all',
      label: t('Collapse All'),
      icon: ListCollapse,
      separatorBefore: true,
      onSelect: () => controls?.collapseAll(),
      disabled: !controls?.canCollapseAll,
    },
    {
      id: 'refresh',
      label: t('Refresh Explorer'),
      icon: RefreshCw,
      onSelect: () => controls?.refresh(),
      disabled: !controls || controls.refreshing,
    },
  ];
  // The folder in this PC's file manager; a paired device has none to show,
  // and a server window's project root is on the server, not this PC.
  const external =
    isRemoteHostRenderer() || (isSshConnectionWindow() && !folder.rel)
      ? undefined
      : {
          label: t('Reveal in Explorer'),
          onOpen: () =>
            void (folder.rel
              ? revealFileFromWindow(folder.project, folder.rel)
              : window.mixdogDesktop?.openProjectInExplorer(folder.project)),
        };
  return (
    <div className="pane-dock-files">
      <DockHeaderRow
        left={
          <div className="browser-tab is-active dock-header-chip">
            <span
              className="browser-tab-select"
              title={folder.rel ? `${folder.project}/${folder.rel}` : folder.project}
            >
              <Folder size={14} aria-hidden="true" />
              <span>{label}</span>
            </span>
          </div>
        }
        actions={actions}
        external={external}
        onClose={onClose}
      />
      <div className="workbench-explorer pane-dock-files-body">
        <FilesRootPane
          projectPath={folder.project}
          gitStatus={null}
          changed={NO_CHANGED_FILES}
          activeFileKey={paneDockFolderRevealKey(folder)}
          active={active}
          readinessKey={`dock-files:${folder.project}`}
          onReadyChange={ignoreReadyChange}
          onOpenFile={openTreeFile}
          onRenameEntry={onRenameEntry}
          onMoveEntry={onMoveEntry}
          revealDir
          revealNonce={folder.nonce}
          onControls={setControls}
        />
      </div>
    </div>
  );
});

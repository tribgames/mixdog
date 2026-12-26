import { errorMessage } from './editor-pane-session-errors';
import { type Dispatch, forwardRef, type SetStateAction, useImperativeHandle, useState } from 'react';
import type { DesktopProjectSummary } from '../shared/contract';
import { t } from './i18n';
import { HostFolderBrowser, parentHostPath } from './HostFolderBrowser';
import { desktopConnection, isSshConnectionWindow } from './desktop-connection';
import { ServerFolderDialog } from './settings/connection-dialogs';
import { isRemoteHostRenderer } from './remote-ui-projection';
import { displayProjectFolder } from './project-folder-label';
import { Dialog } from './ui/dialog';
import { PathField, TextField } from './ui/fields';
import { Group, Row } from './ui/group';

function listServerFolders(path: string) {
  const list = window.mixdogDesktop?.listServerDirectories;
  if (!list) return Promise.reject(new Error('Server folder listing is unavailable.'));
  return list(path);
}

/** Add-project dialog: a name and an OS-chosen folder, nothing else; the
 *  folder never comes from typed text. */
function projectAddDialog({
  addPath,
  addName,
  addError,
  addBusy,
  acceptFolder,
  setAddName,
  setAddError,
  setAddBusy,
  closeAdd,
  onChooseFolder,
  onCreateProject,
  browsing,
  setBrowsing,
  browseStart,
  setServerPicking,
}: {
  browsing: boolean;
  setBrowsing(value: boolean): void;
  /** Opens the server folder dialog of an ssh window. */
  setServerPicking(value: boolean): void;
  browseStart: string;
  addPath: string;
  addName: string;
  addError: string;
  addBusy: boolean;
  /** Takes a chosen folder: its path, and its basename as the name when none is typed. */
  acceptFolder(path: string): void;
  setAddName: Dispatch<SetStateAction<string>>;
  setAddError(value: string): void;
  setAddBusy(value: boolean): void;
  closeAdd(): void;
  onChooseFolder(): Promise<string | null>;
  onCreateProject(path: string, name: string): Promise<void>;
}) {
  return (
    <Dialog
      size="small"
      title={t('Add project')}
      onClose={closeAdd}
      onSubmit={() => {
        setAddBusy(true);
        setAddError('');
        void onCreateProject(addPath, addName.trim())
          .then(() => closeAdd())
          .catch((reason) => setAddError(errorMessage(reason)))
          .finally(() => setAddBusy(false));
      }}
      locked={addBusy}
      main={{ label: t('Add'), disabled: !addPath }}
      error={addError ? { error: addError } : ''}
    >
      <Group>
        <Row title={t('Name')} layout="wide">
          <TextField
            name="project-name"
            value={addName}
            maxLength={120}
            disabled={addBusy}
            placeholder={t('my-project')}
            onChange={setAddName}
          />
        </Row>
        <Row title={t('Folder')} layout="wide">
          {/* Folder comes from a chooser only — the OS dialog, or the in-app
            host browser on a remote surface: prefill the Name with the
            folder's basename once picked. */}
          <PathField
            kind="folder"
            picked
            value={addPath}
            placeholder={t('No folder selected')}
            disabled={addBusy}
            browseLabel={t('Browse…')}
            onBrowse={() => {
              // A server window picks on the server, not with this PC's dialog.
              if (isSshConnectionWindow()) {
                setServerPicking(true);
                return;
              }
              // A remote surface cannot show the host's OS chooser.
              if (isRemoteHostRenderer()) {
                setBrowsing(true);
                return;
              }
              void onChooseFolder().then((selected) => {
                if (selected) acceptFolder(selected);
              });
            }}
          />
          {browsing && (
            <HostFolderBrowser
              startPath={browseStart}
              onCancel={() => setBrowsing(false)}
              onSelect={(selected) => {
                setBrowsing(false);
                acceptFolder(selected);
              }}
            />
          )}
        </Row>
      </Group>
    </Dialog>
  );
}

export interface ProjectAddDialogHandle {
  open(): void;
}

/** The one add-project dialog, hosted outside the sidebar panels so the
 *  Projects panel and the Sessions header open the same instance; it is never
 *  closed by panel activation changes. */
export const ProjectAddDialogHost = forwardRef<
  ProjectAddDialogHandle,
  {
    projects: readonly DesktopProjectSummary[];
    onChooseFolder(): Promise<string | null>;
    onCreateProject(path: string, name: string): Promise<void>;
  }
>(function ProjectAddDialogHost({ projects, onChooseFolder, onCreateProject }, ref) {
  const [addOpen, setAddOpen] = useState(false);
  const [addPath, setAddPath] = useState('');
  const [addName, setAddName] = useState('');
  const [addError, setAddError] = useState('');
  const [addBusy, setAddBusy] = useState(false);
  const [browsing, setBrowsing] = useState(false);
  const [serverPicking, setServerPicking] = useState(false);
  useImperativeHandle(ref, () => ({ open: () => setAddOpen(true) }), []);
  const closeAdd = () => {
    setBrowsing(false);
    setServerPicking(false);
    setAddOpen(false);
    setAddPath('');
    setAddName('');
    setAddError('');
  };
  const acceptFolder = (selected: string) => {
    setAddPath(selected);
    setAddName((current) => (current.trim() ? current : displayProjectFolder(selected)));
    setAddError('');
  };
  if (!addOpen) return null;
  return (
    <>
      {projectAddDialog({
        addPath,
        addName,
        addError,
        addBusy,
        acceptFolder,
        setAddName,
        setAddError,
        setAddBusy,
        closeAdd,
        onChooseFolder,
        onCreateProject,
        browsing,
        setBrowsing,
        setServerPicking,
        browseStart: addPath || parentHostPath(projects[0]?.path ?? '') || projects[0]?.path || '',
      })}
      {/* Beside the add dialog, not inside it: its Escape and backdrop
          handling must not see the server dialog's events. */}
      {serverPicking && (
        <ServerFolderDialog
          serverName={desktopConnection()?.name ?? ''}
          list={listServerFolders}
          onClose={() => setServerPicking(false)}
          onSelect={(selected) => {
            setServerPicking(false);
            acceptFolder(selected);
          }}
        />
      )}
    </>
  );
});

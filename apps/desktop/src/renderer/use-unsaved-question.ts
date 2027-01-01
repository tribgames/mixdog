import { type MutableRefObject, useRef, useState } from 'react';

import { fileErrorCode, PROJECT_UNAVAILABLE, SELECTED_FILE_GRANT_UNAVAILABLE } from '../shared/file-error-codes';
import { showNoticeToast } from './desktop-toasts';
import type { EditorFileHandle } from './editor-pane-model';
import { fileAccessError } from './editor-pane-session-errors';
import { t } from './i18n';
import type { SideFileRef } from './side-file-tabs';
import { fileBaseName } from './text-format';

export type EditorSaveHandle = EditorFileHandle;

export interface UnsavedFile {
  /** Its key among the dirty files and the save handles. */
  key: string;
  title: string;
}

/** `then` gets the files with an edit: `waiting` for an editor to bring it back from its backup, and the `unsaved` rest. */
export type AskEdits = <T extends SideFileRef & { key: string }>(
  /** Looked up again once the backups are read. */
  files: () => readonly T[],
  then: (edits: { unsaved: readonly T[]; waiting: readonly T[] }) => void,
  failed?: (reason: unknown) => void
) => void;

/** Nothing leads any more to a file whose project or grant is gone, nor to its backup: its tab could never close. */
function noBackup(reason: unknown): null {
  if (['ENOENT', PROJECT_UNAVAILABLE, SELECTED_FILE_GRANT_UNAVAILABLE].includes(fileErrorCode(reason) ?? ''))
    return null;
  throw reason;
}

/** One Save / Discard / Cancel question; `proceed` runs once the files are saved or discarded. */
interface PendingUnsavedClose {
  files: readonly UnsavedFile[];
  proceed: () => void;
}

/** Asks before unsaved files lose their place, one question at a time. */
export function useUnsavedQuestion({
  dirtyFileKeys,
  editorSaveHandles,
  handleFileDirty,
}: {
  dirtyFileKeys: ReadonlySet<string>;
  editorSaveHandles: MutableRefObject<Map<string, EditorSaveHandle>>;
  handleFileDirty(key: string, dirty: boolean): void;
}) {
  const [pendingUnsavedCloses, setPendingUnsavedCloses] = useState<PendingUnsavedClose[]>([]);
  const pendingUnsavedClose = pendingUnsavedCloses[0] ?? null;
  const [unsavedCloseBusy, setUnsavedCloseBusy] = useState(false);
  const [unsavedCloseError, setUnsavedCloseError] = useState('');

  const dirtyKeys = useRef(dirtyFileKeys);
  dirtyKeys.current = dirtyFileKeys;
  /** Which files are unsaved: whose editor says so, or that have a backup. One that cannot be read ends it. */
  const askEdits: AskEdits = (files, then, failed = (reason) => void showNoticeToast(fileAccessError(reason))) => {
    const read = window.mixdogDesktop?.readEditorBackup;
    const backups = new Map<string, boolean>();
    const stateOf = ({ key }: { key: string }) => {
      if (dirtyKeys.current.has(key)) return 'dirty';
      if (!read || backups.get(key) === false) return 'done';
      return editorSaveHandles.current.get(key)?.backupState() ?? 'reading';
    };
    const ask = (): void => {
      const here = files();
      const unread = here.filter((file) => !['dirty', 'done'].includes(stateOf(file)) && !backups.has(file.key));
      const reads = unread.map(async ({ key, project, rel, accessToken }) =>
        backups.set(key, Boolean(await read?.(project, rel, accessToken).catch(noBackup)))
      );
      if (reads.length) void Promise.all(reads).then(ask, failed);
      else
        then({
          unsaved: here.filter((file) => ['dirty', 'beside'].includes(stateOf(file))),
          waiting: here.filter((file) => stateOf(file) === 'reading'),
        });
    };
    ask();
  };

  const askUnsaved = (files: readonly UnsavedFile[], proceed: () => void) => {
    setUnsavedCloseError('');
    setPendingUnsavedCloses((queue) =>
      queue.some((entry) => entry.files[0].key === files[0].key) ? queue : [...queue, { files, proceed }]
    );
  };

  /** The files of the question in front are saved or discarded: its action goes on. */
  const settlePending = ({ files, proceed }: PendingUnsavedClose) => {
    setPendingUnsavedCloses((queue) => queue.slice(1));
    setUnsavedCloseError('');
    for (const file of files) handleFileDirty(file.key, false);
    proceed();
  };

  const saveAndClosePendingTab = async () => {
    const pending = pendingUnsavedClose;
    if (!pending || unsavedCloseBusy) return;
    const handles = pending.files.flatMap((file) => editorSaveHandles.current.get(file.key) ?? []);
    if (handles.length < pending.files.length) {
      setUnsavedCloseError(t('The editor is unavailable. Return to the file and try again.'));
      return;
    }
    setUnsavedCloseBusy(true);
    setUnsavedCloseError('');
    let saved = false;
    try {
      const answers: boolean[] = [];
      for (const handle of handles) answers.push(await handle.save());
      saved = answers.every(Boolean);
    } finally {
      setUnsavedCloseBusy(false);
      if (!saved) setUnsavedCloseError(t('The file could not be saved. Resolve the editor error and try again.'));
    }
    if (saved) settlePending(pending);
  };

  /** The same question for a side-dock file; `proceed` runs once its edits are saved or discarded. */
  const confirmSideFileExit = (key: string, target: { project: string; rel: string }, proceed: () => void) =>
    askUnsaved([{ key, title: fileBaseName(target.rel) }], proceed);

  const discardAndClosePendingTab = async () => {
    const pending = pendingUnsavedClose;
    if (!pending || unsavedCloseBusy) return;
    for (const file of pending.files) await editorSaveHandles.current.get(file.key)?.discard();
    settlePending(pending);
  };

  const cancelPendingTabClose = () => {
    if (unsavedCloseBusy) return;
    setPendingUnsavedCloses([]);
    setUnsavedCloseError('');
  };

  return {
    askEdits,
    askUnsaved,
    cancelPendingTabClose,
    confirmSideFileExit,
    discardAndClosePendingTab,
    pendingUnsavedClose,
    saveAndClosePendingTab,
    unsavedCloseBusy,
    unsavedCloseError,
  };
}

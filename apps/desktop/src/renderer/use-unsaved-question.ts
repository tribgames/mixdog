import { type MutableRefObject, useState } from 'react';

import { t } from './i18n';
import { fileBaseName } from './text-format';

export interface EditorSaveHandle {
  save(): Promise<boolean>;
  discard(): Promise<void>;
}

export interface UnsavedFile {
  /** Its key among the dirty files and the save handles. */
  key: string;
  title: string;
}

/** One Save / Discard / Cancel question; `proceed` runs once the files are saved or discarded. */
interface PendingUnsavedClose {
  files: readonly UnsavedFile[];
  proceed: () => void;
}

/** Asks before unsaved files lose their place, one question at a time. */
export function useUnsavedQuestion({
  editorSaveHandles,
  handleFileDirty,
}: {
  editorSaveHandles: MutableRefObject<Map<string, EditorSaveHandle>>;
  handleFileDirty(key: string, dirty: boolean): void;
}) {
  const [pendingUnsavedCloses, setPendingUnsavedCloses] = useState<PendingUnsavedClose[]>([]);
  const pendingUnsavedClose = pendingUnsavedCloses[0] ?? null;
  const [unsavedCloseBusy, setUnsavedCloseBusy] = useState(false);
  const [unsavedCloseError, setUnsavedCloseError] = useState('');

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

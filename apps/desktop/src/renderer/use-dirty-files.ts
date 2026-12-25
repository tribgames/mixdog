import { useCallback, useRef, useState } from 'react';

import type { EditorSaveHandle } from './use-unsaved-question';
import { useUnsentInput } from './use-unsent-input';

/** The files with unsaved edits in this window's editors, by key, and what saves each. */
export function useDirtyFiles(onDirty?: (key: string) => void) {
  const [dirtyFileKeys, setDirtyFileKeys] = useState<ReadonlySet<string>>(() => new Set());
  useUnsentInput(() => dirtyFileKeys.size > 0);
  const editorSaveHandles = useRef(new Map<string, EditorSaveHandle>());

  const handleFileDirty = useCallback(
    (key: string, dirty: boolean) => {
      if (dirty) onDirty?.(key);
      setDirtyFileKeys((current) => {
        if (current.has(key) === dirty) return current;
        const next = new Set(current);
        if (dirty) next.add(key);
        else next.delete(key);
        return next;
      });
    },
    [onDirty]
  );

  const registerEditorSaveHandle = useCallback(
    (key: string, save: EditorSaveHandle | null, released?: EditorSaveHandle) => {
      if (save) editorSaveHandles.current.set(key, save);
      // A pane releases only the handle it registered: the same file may
      // already be owned by another pane or a newer mount of this one.
      else if (!released || editorSaveHandles.current.get(key) === released) editorSaveHandles.current.delete(key);
    },
    []
  );

  return { dirtyFileKeys, editorSaveHandles, handleFileDirty, registerEditorSaveHandle };
}

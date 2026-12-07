import { useEffect, type RefObject } from 'react';
import type { EditorFileLoad } from './editor-file-loader';
import { startEditorDiskWatch } from './editor-disk-watch';
import { fileAccessError } from './editor-pane-session-errors';
import type { ScreenNotice } from './ErrorNotice';

/** While the tab is active, a newer mtime on disk reloads a clean buffer and
 *  flags a dirty one as changed on disk. Binary and oversized files are
 *  skipped. Changes are pushed by the core's file watch; the file is also
 *  checked once when the watch starts, for a change made while the tab was
 *  inactive. */
export function useEditorDiskWatch({
  api,
  projectPath,
  relPath,
  accessToken,
  active,
  load,
  readModel,
  savedMtime,
  savedText,
  held,
  reload,
  setDiskChanged,
  setSaveError,
}: {
  api: typeof window.mixdogDesktop;
  projectPath: string;
  relPath: string;
  accessToken?: string;
  active: boolean;
  load: EditorFileLoad | null;
  readModel: () => import('monaco-editor').editor.ITextModel | null;
  savedMtime: RefObject<number>;
  savedText: RefObject<string>;
  /** Whether an edit the model lacks is held (Rich): unsaved like a dirty
   *  model, so it must not be reloaded over. */
  held?: RefObject<boolean>;
  reload: () => void;
  setDiskChanged: (changed: boolean) => void;
  setSaveError: (notice: ScreenNotice) => void;
}) {
  // biome-ignore lint/correctness/useExhaustiveDependencies: api is the window bridge, re-read each render and kept as a dependency so a re-installed bridge restarts the watch.
  useEffect(() => {
    if (!active || !load || load.binary || load.tooLarge) return undefined;
    let live = true;
    let deferredDuringDrag = false;
    let dragObserver: MutationObserver | null = null;
    const stopDragObserver = () => {
      dragObserver?.disconnect();
      dragObserver = null;
    };
    const check = () => {
      if (!live) return;
      if (document.body.dataset.tabDragging) {
        deferredDuringDrag = true;
        const Observer = window.MutationObserver;
        if (!dragObserver && typeof Observer === 'function') {
          dragObserver = new Observer(() => {
            if (!live || document.body.dataset.tabDragging) return;
            stopDragObserver();
            if (!deferredDuringDrag) return;
            deferredDuringDrag = false;
            check();
          });
          dragObserver.observe(document.body, {
            attributes: true,
            attributeFilter: ['data-tab-dragging'],
          });
        }
        return;
      }
      deferredDuringDrag = false;
      void api
        ?.statProjectFile?.(projectPath, relPath, accessToken)
        .then((info) => {
          if (!live || !info || info.mtimeMs <= savedMtime.current) return;
          const model = readModel();
          const isDirty = Boolean(held?.current) || (model ? model.getValue() !== savedText.current : false);
          if (isDirty) setDiskChanged(true);
          else reload();
        })
        .catch((reason) => {
          if (!live || !readModel()) return;
          setDiskChanged(true);
          setSaveError(fileAccessError(reason));
        });
    };
    const stopWatch = startEditorDiskWatch(api, projectPath, relPath, check, { checkOnStart: true });
    return () => {
      live = false;
      stopDragObserver();
      stopWatch();
    };
  }, [accessToken, active, api, readModel, load, projectPath, relPath, reload]);
}

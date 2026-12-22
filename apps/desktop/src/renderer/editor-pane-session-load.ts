import { useCallback, useEffect, useRef, useState, type Dispatch, type RefObject, type SetStateAction } from 'react';
import { documentPreviewFormatForPath, filePreviewTypeForPath } from '../shared/file-preview';
import {
  normalizeEditorModelText,
  resolveEditorBackup,
  takeEditorFileLoad,
  type EditorFileLoad,
} from './editor-file-loader';
import { documentPreviewFromResult, type DocumentPreview } from './editor-document-model';
import type { EditorRecovery, FilePreview } from './editor-pane-model';
import {
  documentPreviewError,
  fileAccessError,
  isDocumentPasswordRequired,
  isDocumentWrongPassword,
  isOfficePreviewUnavailable,
} from './editor-pane-session-errors';
import type { DocumentPasswordPrompt } from './use-editor-document-pages';
import { useBlobPreviewLease, useMediaSessionEpoch } from './remote-file-preview';
import { isRemoteHostRenderer } from './remote-ui-projection';
import { previewDownloadProgress, previewDownloadRestarted, type PreviewDownload } from './preview-download-status';
import { isPreviewCancelled, releaseRemoteFileResume } from './remote-file-range';
import { reportEditorLoadStage } from './renderer-load-metrics';
import type { ScreenNotice } from './ErrorNotice';
import { t } from './i18n';
import { changedRuns } from './changed-runs';
// @ts-expect-error Monaco publishes no types for its core modules; this is the Selection class its editor API exports.
import { Selection as MonacoSelection } from 'monaco-editor/esm/vs/editor/common/core/selection.js';

type EditorInstance = import('monaco-editor').editor.IStandaloneCodeEditor;
type EditorModel = import('monaco-editor').editor.ITextModel;

const Selection: typeof import('monaco-editor').Selection = MonacoSelection;

/** The edits that make a buffer's text `text`: every line both have keeps its colours. */
function lineEdits(model: EditorModel, text: string) {
  const next = text.split(/\r\n|\r|\n/);
  const count = model.getLineCount();
  const runs = changedRuns(model.getLinesContent(), next);
  const edits = runs.map(({ from, to, start, end }) => {
    const lines = next.slice(start, end);
    if (to < count) {
      return {
        range: { startLineNumber: from + 1, startColumn: 1, endLineNumber: to + 1, endColumn: 1 },
        text: lines.map((line) => `${line}\n`).join(''),
      };
    }
    if (from === 0) return { range: model.getFullModelRange(), text };
    return {
      range: {
        startLineNumber: from,
        startColumn: model.getLineMaxColumn(from),
        endLineNumber: count,
        endColumn: model.getLineMaxColumn(count),
      },
      text: lines.map((line) => `\n${line}`).join(''),
    };
  });
  /** Where a position of the old text is once the edits are made: a kept line takes it along; on a changed one it keeps
   *  its place among the changed lines. The column is clamped to the line. */
  const moved = ({ lineNumber, column }: import('monaco-editor').IPosition) => {
    let line = lineNumber;
    for (const { from, to, start, end } of runs) {
      if (lineNumber <= from) break;
      line = lineNumber <= to ? start + Math.max(1, Math.min(lineNumber - from, end - start)) : lineNumber + end - to;
    }
    return model.validatePosition({ lineNumber: line, column });
  };
  return { edits, moved };
}

/** The text at the top of the editor's view and how far the view is scrolled past it. A view at the start of the file
 *  has none: the start stays in view. */
function topOfView(editor: EditorInstance) {
  const scrollTop = editor.getScrollTop();
  const first = scrollTop > 0 ? editor.getVisibleRanges()[0] : undefined;
  if (!first) return null;
  const position = first.getStartPosition();
  return { position, past: scrollTop - editor.getTopForPosition(position.lineNumber, position.column) };
}

/** Replaces a loaded buffer's text as an undoable edit of the lines that differ. The editor's cursor, selection and the
 *  text at the top of its view stay on their text. */
export function replaceEditorModelText(model: EditorModel, text: string, editor?: EditorInstance | null): void {
  if (model.getValue() === text) return;
  const view =
    editor?.getModel() === model
      ? {
          editor,
          selections: editor.getSelections() ?? [],
          position: editor.getPosition(),
          top: topOfView(editor),
          scrollTop: editor.getScrollTop(),
          scrollLeft: editor.getScrollLeft(),
        }
      : null;
  const selections = view?.selections ?? [];

  model.pushStackElement();
  // An edit is inserted with the buffer's line endings; the text's own must be adopted first.
  const crlf = text.split('\r\n').length - 1;
  const breaks = text.split('\n').length - 1;
  if (breaks > 0) {
    const eol = crlf > breaks / 2 ? '\r\n' : '\n';
    if (model.getEOL() !== eol)
      model.pushEOL((eol === '\r\n' ? 1 : 0) as import('monaco-editor').editor.EndOfLineSequence);
  }
  const { edits, moved } = lineEdits(model, text);
  // A redo makes a step's edits before it switches the step's line endings, so the switch is a step of its own.
  if (edits.length > 0) model.pushStackElement();
  // Monaco trims an auto-indented blank line with the next undoable edit that leaves it alone; an empty edit drops that trim.
  model.applyEdits([]);
  const movedSelection = (selection: import('monaco-editor').Selection) => {
    const start = moved(selection.getSelectionStart());
    const end = moved(selection.getPosition());
    return new Selection(start.lineNumber, start.column, end.lineNumber, end.column);
  };
  const nextSelections = model.pushEditOperations(selections, edits, () =>
    selections.length ? selections.map(movedSelection) : null
  );
  model.pushStackElement();

  if (!view) return;
  if (nextSelections?.length) view.editor.setSelections(nextSelections);
  else if (view.position) view.editor.setPosition(moved(view.position));
  let { scrollTop } = view;
  if (view.top) {
    const { lineNumber, column } = moved(view.top.position);
    scrollTop = view.editor.getTopForPosition(lineNumber, column) + view.top.past;
  }
  view.editor.setScrollPosition({ scrollTop, scrollLeft: view.scrollLeft });
}

export function useEditorSessionLoad({
  api,
  projectPath,
  relPath,
  accessToken,
  notifyReady,
  editorRef,
  readModel,
  markDirty,
  deleteBackup,
  held,
  loadedRef,
  readOnlyRef,
  savedMtime,
  savedDiskText,
  savedText,
  load,
  preview,
  documentPreview,
  error,
  setLoad,
  setError,
  setSaveError,
  setRevertError,
  setPreview,
  setPreviewLoaded,
  setPreviewError,
  setRecovery,
  setDiskChanged,
  setContentRevision,
  resetDocument,
  documentGeneration,
  setDocumentPreview,
  setDocumentError,
  setDocumentOfficeMissing,
  setDocumentPassword,
}: {
  api: typeof window.mixdogDesktop;
  projectPath: string;
  relPath: string;
  accessToken?: string;
  notifyReady(): void;
  editorRef?: RefObject<EditorInstance | null>;
  readModel: () => import('monaco-editor').editor.ITextModel | null;
  markDirty: (next: boolean) => void;
  deleteBackup: () => Promise<unknown>;
  /** Whether Rich holds an edit the model lacks (unsaved like a model edit). */
  held?: RefObject<boolean>;
  loadedRef: RefObject<boolean>;
  readOnlyRef: RefObject<boolean>;
  savedMtime: RefObject<number>;
  savedDiskText: RefObject<string>;
  savedText: RefObject<string>;
  load: EditorFileLoad | null;
  preview: FilePreview | null;
  documentPreview: DocumentPreview | null;
  error: ScreenNotice;
  setLoad: Dispatch<SetStateAction<EditorFileLoad | null>>;
  setError: (notice: ScreenNotice) => void;
  setSaveError: (notice: ScreenNotice) => void;
  setRevertError: (notice: ScreenNotice) => void;
  setPreview: (preview: FilePreview | null) => void;
  setPreviewLoaded: (loaded: boolean) => void;
  setPreviewError: (message: string) => void;
  setRecovery: (recovery: EditorRecovery | null) => void;
  setDiskChanged: (changed: boolean) => void;
  setContentRevision: Dispatch<SetStateAction<number>>;
  resetDocument: () => number;
  documentGeneration: RefObject<number>;
  setDocumentPreview: (preview: DocumentPreview | null) => void;
  setDocumentError: (notice: ScreenNotice) => void;
  setDocumentOfficeMissing: (missing: boolean) => void;
  setDocumentPassword: (prompt: DocumentPasswordPrompt | null) => void;
}) {
  // The ordinary text/binary read, extracted so a document whose conversion
  // fails still lands on the binary notice — with its "open in the default
  // app" escape — instead of a dead-end error screen.
  const readFileContents = useCallback(() => {
    if (!api?.readProjectFile) {
      setError(t('Desktop file access is unavailable.'));
      return;
    }
    // A later reload supersedes this read, and an edit made to a shown buffer
    // while it is in flight is newer than the disk text it returns.
    const generation = documentGeneration.current;
    const shownText = loadedRef.current ? (readModel()?.getValue() ?? null) : null;
    const shownHeld = Boolean(held?.current);
    void takeEditorFileLoad(api, projectPath, relPath, accessToken, !loadedRef.current, true)
      .then(({ file: result, backup }) => {
        if (generation !== documentGeneration.current) return;
        if (shownText !== null && (readModel()?.getValue() !== shownText || (Boolean(held?.current) && !shownHeld))) {
          if (result.content !== savedDiskText.current) setDiskChanged(true);
          return;
        }
        readOnlyRef.current = Boolean(result.readOnly);
        // A read-only file has no save path, so a stale backup never applies.
        // The baseline is normalized like Monaco's model text, or mixed line
        // endings would make the file dirty on mount.
        const normalized = normalizeEditorModelText(result.content);
        const resolution = result.readOnly
          ? { content: normalized, savedContent: normalized, recovery: null, discardBackup: false }
          : resolveEditorBackup(result.content, backup);
        const content = resolution.content;
        let nextRecovery: EditorRecovery | null = null;
        if (!result.binary && !result.tooLarge && !result.readOnly) {
          nextRecovery = resolution.recovery;
          if (resolution.discardBackup) {
            void deleteBackup().catch(() => undefined);
          }
        }
        const wasLoaded = loadedRef.current;
        loadedRef.current = true;
        savedMtime.current = result.mtimeMs;
        savedDiskText.current = result.content;
        savedText.current = resolution.savedContent;
        setLoad({ ...result, content });
        setRecovery(nextRecovery);
        setDiskChanged(false);
        const model = readModel();
        if (model && model.getValue() !== content) {
          if (wasLoaded) replaceEditorModelText(model, content, editorRef?.current ?? null);
          else model.setValue(content);
        }
        markDirty(content !== resolution.savedContent);
        setContentRevision((revision) => revision + 1);
      })
      .catch((reason) => {
        if (generation !== documentGeneration.current) return;
        setError(fileAccessError(reason));
        if (loadedRef.current) setDiskChanged(true);
      });
  }, [
    accessToken,
    api,
    deleteBackup,
    documentGeneration,
    editorRef,
    held,
    readModel,
    markDirty,
    projectPath,
    relPath,
    loadedRef,
    readOnlyRef,
    savedMtime,
    savedDiskText,
    savedText,
    setLoad,
    setError,
    setRecovery,
    setDiskChanged,
    setContentRevision,
  ]);

  const previewOpened = useCallback(
    (result: { mtimeMs: number }): void => {
      loadedRef.current = true;
      savedMtime.current = result.mtimeMs;
      savedDiskText.current = '';
      savedText.current = '';
      setLoad({
        content: '',
        mtimeMs: result.mtimeMs,
        binary: true,
        tooLarge: false,
        encoding: 'utf8',
      });
      setRecovery(null);
      setDiskChanged(false);
      markDirty(false);
    },
    [loadedRef, markDirty, savedDiskText, savedMtime, savedText, setDiskChanged, setLoad, setRecovery]
  );

  // Bumped by every password try and by Cancel: only the latest try may open
  // the preview or change the question.
  const passwordAttempt = useRef(0);
  /** Re-requests the protected document's first page with `password`. The
   *  password lives only in this call; a wrong one keeps the question open. */
  const unlockDocument = useCallback(
    (password: string) => {
      const reader = api?.previewDocumentPages;
      if (!reader || !password) return;
      const generation = documentGeneration.current;
      const attempt = ++passwordAttempt.current;
      const current = () => generation === documentGeneration.current && attempt === passwordAttempt.current;
      setDocumentPassword({ wrong: false, busy: true });
      void reader(projectPath, relPath, accessToken, { pages: [1], password })
        .then((result) => {
          if (!current()) return;
          setDocumentPassword(null);
          setDocumentError('');
          setDocumentPreview(documentPreviewFromResult(result));
          previewOpened(result);
        })
        .catch((reason) => {
          if (!current()) return;
          if (isDocumentWrongPassword(reason)) {
            setDocumentPassword({ wrong: true, busy: false });
            return;
          }
          setDocumentPassword(isDocumentPasswordRequired(reason) ? { wrong: false, busy: false } : null);
          setDocumentError(documentPreviewError(reason));
          setDocumentOfficeMissing(isOfficePreviewUnavailable(reason));
        });
    },
    [
      accessToken,
      api,
      documentGeneration,
      previewOpened,
      projectPath,
      relPath,
      setDocumentError,
      setDocumentOfficeMissing,
      setDocumentPassword,
      setDocumentPreview,
    ]
  );
  /** Closes the question; the pane keeps the "password-protected" notice. */
  const cancelDocumentPassword = useCallback(() => {
    passwordAttempt.current += 1;
    setDocumentPassword(null);
  }, [setDocumentPassword]);

  // A new media session (reconnect) kills a streamed preview's URL, and hiding
  // a retained pane releases its blob lease: fetch the URL again and swap only
  // the preview. The text model and dirty state (an editable SVG's unsaved source)
  // are never touched.
  const mediaSession = useMediaSessionEpoch();
  const [blobRefreshEpoch, setBlobRefreshEpoch] = useState(0);
  const refreshRevokedBlob = useCallback(() => {
    setBlobRefreshEpoch((count) => count + 1);
  }, []);
  const blobLease = useBlobPreviewLease(preview?.url ?? '', refreshRevokedBlob);
  // A paired device that downloads the file whole before it shows (no media lane): its bytes so far, and the stop of that load.
  const [previewDownload, setPreviewDownload] = useState<PreviewDownload | null>(null);
  const previewStop = useRef<AbortController | null>(null);
  // The token its bytes so far are kept under: a reload after a lost connection goes on from them. The load lets them go on
  // success or failure (remote-file-preview.ts); Cancel and closing the file let them go here.
  const previewResume = useRef<object>({});
  useEffect(
    () => () => {
      previewStop.current?.abort();
      releaseRemoteFileResume(previewResume.current);
    },
    []
  );
  const cancelPreview = useCallback(() => previewStop.current?.abort(), []);
  // The file the shown preview is of: read again after it changed on disk, its picture stays until the new one is in.
  const previewFile = useRef('');

  const reload = useCallback(() => {
    blobLease.releasePending();
    previewStop.current?.abort();
    previewStop.current = null;
    setPreviewDownload(null);
    setError('');
    setSaveError('');
    setRevertError('');
    setPreviewError('');
    const file = `${projectPath}\0${relPath}`;
    if (previewFile.current !== file) {
      previewFile.current = file;
      setPreviewLoaded(false);
      setPreview(null);
    }
    passwordAttempt.current += 1;
    const generation = resetDocument();
    // PDFs go through the page viewer below (our scroller, scrollbars and
    // zoom) instead of the browser's PDF viewer; without that API the binary
    // notice offers "Open in default app".
    const nativeKind = filePreviewTypeForPath(relPath)?.kind;
    if (nativeKind && nativeKind !== 'pdf' && api?.previewProjectFile) {
      // SVG is also text: its source loads alongside the image preview so the
      // Preview/Source toggle switches views without a reload.
      const svg = /\.svg$/i.test(relPath);
      if (svg) readFileContents();
      // The PC's own window streams the file; its bridge carries no signal or callback.
      const stop = isRemoteHostRenderer() ? new AbortController() : null;
      previewStop.current = stop;
      const download = stop
        ? {
            signal: stop.signal,
            resume: previewResume.current,
            onProgress: (received: number, total: number) => {
              if (generation === documentGeneration.current)
                setPreviewDownload((current) => previewDownloadProgress(current, received, total));
            },
            onRestart: () => {
              if (generation === documentGeneration.current) setPreviewDownload(previewDownloadRestarted);
            },
          }
        : undefined;
      void api
        .previewProjectFile(projectPath, relPath, accessToken, download)
        .then((result) => {
          if (generation !== documentGeneration.current) return;
          setPreviewDownload(null);
          blobLease.hold(result.url);
          setPreview(result);
          if (!svg) previewOpened(result);
        })
        .catch((reason) => {
          if (generation !== documentGeneration.current) return;
          if (isPreviewCancelled(reason)) releaseRemoteFileResume(previewResume.current);
          setPreviewDownload(null);
          previewFile.current = '';
          setPreview(null);
          if (svg) return;
          setLoad(null);
          setError(isPreviewCancelled(reason) ? t('Cancelled') : fileAccessError(reason));
        });
      return;
    }
    // Documents render as in-app pages on desktop and remote alike. A failed
    // conversion keeps the binary notice with its manual "Open in default
    // app" escape; opening or restoring a tab never launches an OS program.
    const documentFormat = nativeKind === 'pdf' ? 'pdf' : documentPreviewFormatForPath(relPath);
    const documentFailed = (reason: unknown): void => {
      setDocumentError(documentPreviewError(reason));
      setDocumentOfficeMissing(isOfficePreviewUnavailable(reason));
      setDocumentPassword(isDocumentPasswordRequired(reason) ? { wrong: false, busy: false } : null);
      readFileContents();
    };
    if (documentFormat && api?.previewDocumentPages) {
      void api
        .previewDocumentPages(projectPath, relPath, accessToken, { pages: [1] })
        .then((result) => {
          if (generation !== documentGeneration.current) return;
          setDocumentPreview(documentPreviewFromResult(result));
          previewOpened(result);
        })
        .catch((reason) => {
          if (generation === documentGeneration.current) documentFailed(reason);
        });
      return;
    }
    readFileContents();
  }, [
    accessToken,
    api,
    blobLease,
    documentGeneration,
    previewOpened,
    projectPath,
    readFileContents,
    relPath,
    resetDocument,
    setDocumentError,
    setDocumentOfficeMissing,
    setDocumentPassword,
    setDocumentPreview,
    setLoad,
    setError,
    setSaveError,
    setRevertError,
    setPreview,
    setPreviewLoaded,
    setPreviewError,
  ]);

  useEffect(() => {
    reload();
  }, [reload]);
  const shownRefresh = useRef(`${mediaSession}:${blobRefreshEpoch}`);
  const previewShown = useRef(false);
  previewShown.current = preview !== null;
  // The newest renewal: only its URL is shown, whichever answers last.
  const renewal = useRef<Promise<void> | null>(null);
  /** Resolves the shown preview's URL again (a new media session, a released blob, a stream whose lease ended) and swaps only the
   *  preview; settles once it is set or the file is no longer the one shown. A renewal a newer one replaced settles with that one. */
  const renewPreview = useCallback((): Promise<void> => {
    if (!previewShown.current || !api?.previewProjectFile) return Promise.resolve();
    const generation = documentGeneration.current;
    const current: Promise<void> = api.previewProjectFile(projectPath, relPath, accessToken).then(
      (result) => {
        if (renewal.current !== current) return renewal.current ?? undefined;
        if (generation !== documentGeneration.current) return;
        blobLease.hold(result.url);
        setPreview(result);
      },
      (reason: unknown) => {
        if (renewal.current !== current) return renewal.current ?? undefined;
        throw reason;
      }
    );
    renewal.current = current;
    return current;
  }, [api, blobLease, documentGeneration, projectPath, relPath, accessToken, setPreview]);
  useEffect(() => {
    const token = `${mediaSession}:${blobRefreshEpoch}`;
    if (shownRefresh.current === token) return;
    shownRefresh.current = token;
    void renewPreview().catch(() => undefined);
  }, [mediaSession, blobRefreshEpoch, renewPreview]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: documentPreview is read but deliberately not a trigger - reload() clears it while the previous binary load is still present, and re-running then would announce the binary fallback before the new document opens.
  useEffect(() => {
    if ((error && !load) || (load && !preview && !documentPreview && (load.binary || load.tooLarge))) {
      reportEditorLoadStage(projectPath, relPath, accessToken, 'fallback-ready', '', true);
      notifyReady();
    }
  }, [accessToken, error, load, notifyReady, preview, projectPath, relPath]);

  return { reload, unlockDocument, cancelDocumentPassword, renewPreview, previewDownload, cancelPreview };
}

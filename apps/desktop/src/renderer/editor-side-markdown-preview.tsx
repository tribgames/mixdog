import { type UIEvent, useContext, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { EditorMarkdownPreview } from './EditorTextViews';
import { EditorOutline, useMarkdownOutline } from './editor-markdown-outline';
import { startEditorDiskWatch } from './editor-disk-watch';
import { errorMessageText, errorSummary } from './ErrorNotice';
import { monaco } from './monaco-setup';
import type { SideFileChrome } from './side-surface-strip';
import { revealFileFromWindow } from './server-transfers';
import { isRemoteHostRenderer } from './remote-ui-projection';
import { explorerAbsolutePath } from './explorer-tree-model';
import { copyTextToClipboard } from './text-format';
import { emptyStateHost } from './empty-state-host';
import { ParkedSurfaceContext } from './side-file-editor-portals';
import { UNSEEN_VIEWER_MS, useInFront, useUnseenRelease, useWindowSeen } from './unseen';

export default function EditorSideMarkdownPreview({
  projectPath,
  relPath,
  accessToken,
  active,
  onSideChrome,
  onOpenFile,
}: {
  projectPath: string;
  relPath: string;
  accessToken?: string;
  /** Its tab is the one in front, in an open dock. */
  active: boolean;
  onSideChrome(chrome: SideFileChrome | null): void;
  onOpenFile?(project: string, rel: string, line?: number): void;
}) {
  const abs = `${projectPath.replace(/[\\/]+$/, '')}/${relPath}`;
  const [text, setText] = useState('');
  const [error, setError] = useState<unknown>('');
  const [tocOpen, setTocOpen] = useState(false);
  const surfaceRef = useRef<HTMLDivElement | null>(null);
  const { headings, activeId } = useMarkdownOutline(surfaceRef, tocOpen, true);
  const inFront = useInFront(active);
  const letGo = useContext(ParkedSurfaceContext);
  // Noted as it scrolls: hidden it reads 0.
  const scrolled = useRef(false);
  const noteScroll = ({ target }: UIEvent<HTMLDivElement>) => {
    if (target === surfaceRef.current?.firstElementChild) scrolled.current = (target as Element).scrollTop > 0;
  };
  // Opened again it starts at its top with no outline: one that stands elsewhere is kept.
  useUnseenRelease({
    seen: (useWindowSeen() && inFront) || !letGo || tocOpen,
    after: UNSEEN_VIEWER_MS,
    held: () => scrolled.current,
    once: true,
    release: () => letGo?.(),
  });

  // Out of sight it follows nothing and keeps what it shows; in front again it has the present text before it is painted.
  useLayoutEffect(() => {
    if (!inFront) return undefined;
    const uri = monaco.Uri.parse(abs);
    let content: { dispose(): void } | null = null;
    let disposal: { dispose(): void } | null = null;
    let stopWatch: (() => void) | null = null;
    let diskMtime = -1;
    let live = true;
    let typingTimer = 0;
    const cancelTyping = () => {
      window.clearTimeout(typingTimer);
      typingTimer = 0;
    };
    const api = window.mixdogDesktop;
    // No open model: show the file as saved, and keep following the disk.
    // Bumped whenever the disk-following session ends, so late responses are ignored.
    let epoch = 0;
    const readDisk = (mine: number) =>
      api
        ?.readProjectFile?.(projectPath, relPath, accessToken)
        .then((file) => {
          if (!live || mine !== epoch || monaco.editor.getModel(uri)) return;
          diskMtime = file.mtimeMs;
          setError('');
          setText(file.content);
        })
        .catch((reason) => {
          if (live && mine === epoch && !monaco.editor.getModel(uri)) setError(reason);
        });
    const followDisk = () => {
      stopWatch?.();
      const mine = ++epoch;
      // Single-flight: a tick is skipped while a read or stat is still pending.
      let busy = true;
      void Promise.resolve(readDisk(mine)).finally(() => {
        busy = false;
      });
      stopWatch = startEditorDiskWatch(api, projectPath, relPath, () => {
        if (busy) return;
        busy = true;
        void Promise.resolve(
          api
            ?.statProjectFile?.(projectPath, relPath, accessToken)
            .then((info) => {
              if (live && mine === epoch && info.mtimeMs !== diskMtime) return readDisk(mine);
            })
            .catch((reason) => {
              if (live && mine === epoch && !monaco.editor.getModel(uri)) setError(reason);
            })
        ).finally(() => {
          busy = false;
        });
      });
    };
    const follow = (model: import('monaco-editor').editor.ITextModel) => {
      epoch += 1;
      cancelTyping();
      content?.dispose();
      disposal?.dispose();
      stopWatch?.();
      stopWatch = null;
      setError('');
      setText(model.getValue());
      // Each render re-parses the whole document, so a burst of keystrokes renders once.
      content = model.onDidChangeContent(() => {
        window.clearTimeout(typingTimer);
        typingTimer = window.setTimeout(() => {
          typingTimer = 0;
          setText(model.getValue());
        }, 100);
      });
      // The main tab closed (possibly discarding edits): fall back to the disk.
      disposal = model.onWillDispose(() => {
        cancelTyping();
        content?.dispose();
        content = null;
        followDisk();
      });
    };
    const existing = monaco.editor.getModel(uri);
    if (existing) follow(existing);
    else followDisk();
    // The main tab's model may be created after this view.
    const created = monaco.editor.onDidCreateModel((model) => {
      if (model.uri.toString() === uri.toString()) follow(model);
    });
    return () => {
      live = false;
      epoch += 1;
      cancelTyping();
      content?.dispose();
      disposal?.dispose();
      stopWatch?.();
      created.dispose();
    };
  }, [inFront, abs, projectPath, relPath, accessToken]);

  useEffect(() => {
    onSideChrome({
      editable: false,
      dirty: false,
      saving: false,
      save() {},
      toc: { open: tocOpen, onToggle: () => setTocOpen((open) => !open) },
      // A paired device has no file manager of the PC's: it copies the path.
      ...(isRemoteHostRenderer()
        ? { copyPath: () => void copyTextToClipboard(explorerAbsolutePath(projectPath, relPath)) }
        : { reveal: () => void revealFileFromWindow(projectPath, relPath, accessToken) }),
    });
  }, [onSideChrome, tocOpen, projectPath, relPath, accessToken]);
  useEffect(() => () => onSideChrome(null), [onSideChrome]);

  return (
    <div className="editor-pane">
      <div className="editor-pane-body">
        <div className="editor-md-layout">
          <div className="editor-md-surface" ref={surfaceRef} onScrollCapture={noteScroll}>
            {error ? (
              <div
                className="editor-pane-notice mx-empty-state"
                ref={emptyStateHost}
                role="alert"
                title={errorMessageText(error) || undefined}
              >
                {errorSummary(error)}
              </div>
            ) : (
              <EditorMarkdownPreview text={text} projectPath={projectPath} relPath={relPath} onOpenFile={onOpenFile} />
            )}
          </div>
          {tocOpen && <EditorOutline headings={headings} activeId={activeId} />}
        </div>
      </div>
    </div>
  );
}

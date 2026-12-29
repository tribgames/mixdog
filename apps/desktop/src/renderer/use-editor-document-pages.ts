// In-app page preview of PDFs and office documents: the page set and its
// per-batch failures, the one-request-at-a-time page loader, and the stat poll
// that refreshes a shown preview when the file changes on disk.
import { useCallback, useEffect, useRef, useState } from 'react';
import {
  documentRevision,
  mergeDocumentPreviewPages,
  type DocumentPageError,
  type DocumentPreview,
} from './editor-document-model';
import { startEditorDiskWatch } from './editor-disk-watch';
import type { ScreenNotice } from './ErrorNotice';

/** The pane's password question for a protected document. */
export interface DocumentPasswordPrompt {
  /** The last password given did not open it. */
  wrong: boolean;
  /** A password is being tried. */
  busy: boolean;
}

export function useEditorDocumentPages({
  api,
  projectPath,
  relPath,
  accessToken,
}: {
  api: typeof window.mixdogDesktop;
  projectPath: string;
  relPath: string;
  accessToken?: string;
}) {
  const [documentPreview, setDocumentPreview] = useState<DocumentPreview | null>(null);
  const [documentError, setDocumentError] = useState<ScreenNotice>('');
  // The failure was "no LibreOffice or Microsoft Office": the one preview error
  // the pane can offer to fix.
  const [documentOfficeMissing, setDocumentOfficeMissing] = useState(false);
  // The failure was "password-protected" and a password can open it: the pane
  // asks for one. Only whether the last try was wrong and whether one is in
  // flight are kept, never the password.
  const [documentPassword, setDocumentPassword] = useState<DocumentPasswordPrompt | null>(null);
  const [documentPagesLoading, setDocumentPagesLoading] = useState(false);
  const [documentPageErrors, setDocumentPageErrors] = useState<Record<number, DocumentPageError>>({});
  const documentPagesInFlight = useRef(false);
  // Bumped whenever the document is (re)opened: a page result that belongs to an
  // earlier opening is dropped instead of merged into the new one.
  const documentGeneration = useRef(0);
  const documentPreviewRef = useRef<DocumentPreview | null>(null);
  documentPreviewRef.current = documentPreview;
  const documentWidth = useRef<number | undefined>(undefined);
  // A change on disk was seen while a page batch was in flight: page 1 is
  // reloaded when the batch ends.
  const documentRefreshPending = useRef(false);

  /** Starts a fresh opening and returns its generation. */
  const resetDocument = useCallback((): number => {
    setDocumentPreview(null);
    setDocumentError('');
    setDocumentOfficeMissing(false);
    setDocumentPassword(null);
    setDocumentPageErrors({});
    documentGeneration.current += 1;
    documentPagesInFlight.current = false;
    setDocumentPagesLoading(false);
    documentWidth.current = undefined;
    documentRefreshPending.current = false;
    return documentGeneration.current;
  }, []);

  // Page images arrive as the viewer scrolls. One request at a time: the
  // conversion is shared, but each page is its own rasterization and a phone
  // gains nothing from three of them racing down the same link.
  const loadDocumentPages = useCallback(
    function load(pages: number[], maxWidth?: number) {
      const reader = api?.previewDocumentPages;
      if (!reader || pages.length === 0 || documentPagesInFlight.current) return;
      const generation = documentGeneration.current;
      documentPagesInFlight.current = true;
      setDocumentPagesLoading(true);
      if (maxWidth) documentWidth.current = maxWidth;
      // A retried batch starts clean: its failure marks leave with the request.
      setDocumentPageErrors((current) => {
        if (!pages.some((page) => current[page])) return current;
        const next = { ...current };
        for (const page of pages) delete next[page];
        return next;
      });
      void reader(projectPath, relPath, accessToken, maxWidth ? { pages, maxWidth } : { pages })
        .then((result) => {
          if (generation !== documentGeneration.current) return;
          const current = documentPreviewRef.current;
          if (!current) return;
          const next = mergeDocumentPreviewPages(current, result);
          // Another revision replaced the preview: nothing of the old one survives,
          // failures included.
          if (documentRevision(current) !== documentRevision(next)) setDocumentPageErrors({});
          setDocumentPreview(next);
        })
        .catch((reason) => {
          if (generation !== documentGeneration.current) return;
          // Page-local: pages that already arrived stay, only this batch is marked.
          const message = reason instanceof Error ? reason.message : String(reason);
          setDocumentPageErrors((current) => {
            const next = { ...current };
            for (const page of pages) next[page] = { message, batch: pages };
            return next;
          });
        })
        .finally(() => {
          if (generation !== documentGeneration.current) return;
          documentPagesInFlight.current = false;
          setDocumentPagesLoading(false);
          if (documentRefreshPending.current) {
            documentRefreshPending.current = false;
            load([1], documentWidth.current);
          }
        });
    },
    [accessToken, api, projectPath, relPath]
  );

  /** Lets go of the page images; their sizes stay, so the document keeps its layout until they are asked for again. */
  const releaseDocumentPages = useCallback(() => {
    setDocumentPreview(
      (current) => current && { ...current, pages: current.pages.map((page) => ({ ...page, base64: '' })) }
    );
  }, []);

  return {
    releaseDocumentPages,
    documentPreview,
    setDocumentPreview,
    documentError,
    setDocumentError,
    documentOfficeMissing,
    setDocumentOfficeMissing,
    documentPassword,
    setDocumentPassword,
    documentPagesLoading,
    documentPageErrors,
    documentGeneration,
    resetDocument,
    loadDocumentPages,
    documentPreviewRef,
    documentPagesInFlight,
    documentWidth,
    documentRefreshPending,
  };
}

export function useEditorPreviewPoll({
  api,
  projectPath,
  relPath,
  accessToken,
  active,
  previewWatched,
  savedMtime,
  reload,
  loadDocumentPages,
  documentPreviewRef,
  documentPagesInFlight,
  documentWidth,
  documentRefreshPending,
}: {
  api: typeof window.mixdogDesktop;
  projectPath: string;
  relPath: string;
  accessToken?: string;
  active: boolean;
  previewWatched: boolean;
  savedMtime: { current: number };
  reload(): void;
  loadDocumentPages(pages: number[], maxWidth?: number): void;
  documentPreviewRef: { current: DocumentPreview | null };
  documentPagesInFlight: { current: boolean };
  documentWidth: { current: number | undefined };
  documentRefreshPending: { current: boolean };
}) {
  // Each `fs/changed` already closes a burst of writes (the core batches
  // them), so one sighting of a new revision is enough to refresh.
  useEffect(() => {
    if (!active || !previewWatched) return undefined;
    return startEditorDiskWatch(
      api,
      projectPath,
      relPath,
      () => {
        if (document.body.dataset.tabDragging) return;
        void api
          ?.statProjectFile?.(projectPath, relPath, accessToken)
          .then((info) => {
            if (!info) return;
            const shown = documentPreviewRef.current;
            if (!shown) {
              if (info.mtimeMs !== savedMtime.current) reload();
            } else if (documentRevision(shown) !== documentRevision(info)) {
              if (documentPagesInFlight.current) documentRefreshPending.current = true;
              else loadDocumentPages([1], documentWidth.current);
            }
          })
          .catch(() => undefined);
      },
      { checkOnStart: true }
    );
  }, [
    accessToken,
    active,
    api,
    documentPagesInFlight,
    documentPreviewRef,
    documentRefreshPending,
    documentWidth,
    loadDocumentPages,
    previewWatched,
    projectPath,
    relPath,
    reload,
    savedMtime,
  ]);
}

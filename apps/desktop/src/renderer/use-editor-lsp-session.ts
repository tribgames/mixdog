import { useCallback, useEffect, useRef, useState, type RefObject } from 'react';
import type { DesktopLspCapabilities, DesktopLspRequestMethod, DesktopLspServerState } from '../shared/contract';
import { parseCodeGraphSymbols, type EditorCodeGraphMode } from './editor-code-graph';
import { documentFormatterAvailable } from './editor-format-document';
import { hasLspProviderFeature } from './editor-lsp-providers';
import {
  acceptEditorLspState,
  clearActiveEditorDocument,
  setEditorOutline,
  type EditorOutlineItem,
} from './editor-language-store';
import {
  applyLspWorkspaceEdit,
  codeGraphOutlineItems,
  ensureGraphProviders,
  lspCapabilitiesByLanguage,
  lspDocumentSymbols,
  lspReadyLanguages,
  type EditorGraphContext,
} from './editor-monaco-providers';
import { localCoreLink, subscribeLocalCoreLink } from './local-core-link';
import { currentRemoteConnectionState, subscribeRemoteConnectionState } from './remote-connection-state';

type EditorInstance = import('monaco-editor').editor.IStandaloneCodeEditor;

const REMOTE_RECONNECTED_EVENT = 'mixdog:remote-reconnected';

let nextLspAttachmentSeq = 0;

function createLspAttachmentId(): string {
  const random =
    typeof globalThis.crypto?.randomUUID === 'function'
      ? globalThis.crypto.randomUUID()
      : Math.random().toString(36).slice(2, 10);
  return `att-${++nextLspAttachmentSeq}-${random}`;
}

export function useEditorLspSession({
  editorRef,
  modelRef,
  graphContextRef,
  callHierarchyContextKey,
  projectPath,
  relPath,
  active,
  codeGraph,
  onOutline,
  onLanguageError,
}: {
  editorRef: RefObject<EditorInstance | null>;
  modelRef?: RefObject<import('monaco-editor').editor.ITextModel | null>;
  graphContextRef: RefObject<EditorGraphContext>;
  callHierarchyContextKey: RefObject<import('monaco-editor').editor.IContextKey<boolean> | null>;
  projectPath: string;
  relPath: string;
  active: boolean;
  codeGraph?(mode: EditorCodeGraphMode, query: string): Promise<string>;
  onOutline(rows: EditorOutlineItem[]): void;
  onLanguageError(reason: unknown): void;
}) {
  const api = window.mixdogDesktop;
  const readModel = useCallback(
    () => editorRef.current?.getModel() ?? modelRef?.current ?? null,
    [editorRef, modelRef]
  );
  const [modelUri, setModelUri] = useState('');
  const [, setFeatureRevision] = useState(0);
  const mountedRef = useRef(true);
  const linkInterrupted = useRef(false);
  const lspReady = useRef(false);
  const lspCapabilities = useRef<DesktopLspCapabilities | null>(null);
  const lspCapabilitiesKey = useRef('');
  const lspLanguageId = useRef('');
  const lspLastVersion = useRef(-1);
  const lspOpenPromise = useRef<Promise<DesktopLspServerState> | null>(null);
  const lspClosePromise = useRef<Promise<unknown> | null>(null);
  const lspAttachmentId = useRef('');
  const lspEverOpened = useRef(false);
  const lspAttached = useRef(false);
  const lspBackgroundUses = useRef(0);
  const lspAttachmentEpoch = useRef(0);
  const lspReopenAt = useRef(0);
  const lspChangeTimer = useRef<number | null>(null);
  const outlineTimer = useRef<number | null>(null);
  const languageDisposables = useRef<Array<{ dispose(): void }>>([]);
  const lspMarkerSignature = useRef('');
  const activeRef = useRef(active);
  activeRef.current = active;

  const publishOutline = useCallback(
    (uri: string, rows: EditorOutlineItem[]) => {
      setEditorOutline(uri, rows);
      onOutline(rows);
    },
    [onOutline]
  );

  const acceptLspState = useCallback(
    (state: DesktopLspServerState, languageId: string) => {
      acceptEditorLspState(projectPath, relPath, languageId, state);
      lspReady.current = state.available;
      if (!state.available) {
        lspLastVersion.current = -1;
        if (state.status === 'stopped') lspReopenAt.current = 0;
      }
      lspCapabilities.current = state.capabilities ?? null;
      graphContextRef.current.lspCapabilities = state.capabilities ?? undefined;
      callHierarchyContextKey.current?.set(Boolean(state.available && state.capabilities?.callHierarchy));
      if (state.available && state.capabilities) {
        lspCapabilitiesByLanguage.set(languageId, state.capabilities);
        lspReadyLanguages.add(languageId);
        ensureGraphProviders(languageId);
      }
      // The provider claim is part of the key: the toolbar's Format item
      // depends on it, and a claim can land with unchanged capabilities.
      const key = `${JSON.stringify(state.capabilities ?? null)}|${documentFormatterAvailable(state.capabilities, hasLspProviderFeature(languageId, 'formatting'))}`;
      if (key !== lspCapabilitiesKey.current) {
        lspCapabilitiesKey.current = key;
        setFeatureRevision((revision) => revision + 1);
      }
    },
    [callHierarchyContextKey, graphContextRef, projectPath, relPath]
  );

  const ownsDocument = useCallback(
    (model: import('monaco-editor').editor.ITextModel, epoch: number) =>
      mountedRef.current &&
      !linkInterrupted.current &&
      lspAttached.current &&
      epoch === lspAttachmentEpoch.current &&
      !model.isDisposed?.(),
    []
  );

  // biome-ignore lint/correctness/useExhaustiveDependencies: `api` is the bridge object; its methods are read at call time.
  const openAttachedDocument = useCallback(
    (
      model: import('monaco-editor').editor.ITextModel,
      languageId: string,
      epoch: number,
      attachmentId: string
    ): Promise<DesktopLspServerState | null> => {
      const lspDocument = api?.lspDocument;
      if (!lspDocument || !ownsDocument(model, epoch)) return Promise.resolve(null);
      const version = model.getVersionId();
      const opening = lspDocument({
        kind: 'open',
        projectPath,
        relPath,
        languageId,
        version,
        content: model.getValue(),
        attachmentId,
      });
      lspOpenPromise.current = opening;
      return opening.then((state) => {
        if (!ownsDocument(model, epoch)) return null;
        if (state.available) {
          lspEverOpened.current = true;
          lspLastVersion.current = version;
          lspReopenAt.current = 0;
        }
        acceptLspState(state, languageId);
        return state;
      });
    },
    [acceptLspState, api, ownsDocument, projectPath, relPath]
  );

  // biome-ignore lint/correctness/useExhaustiveDependencies: `api` is the bridge object; its methods are read at call time.
  const syncLsp = useCallback(
    async (kind: 'change' | 'save' = 'change', savedContent?: string): Promise<boolean> => {
      const model = readModel();
      const lspDocument = api?.lspDocument;
      const epoch = lspAttachmentEpoch.current;
      if (!model || !lspDocument || !ownsDocument(model, epoch)) return false;
      const saved =
        kind === 'save' ? { version: model.getVersionId(), content: savedContent ?? model.getValue() } : null;
      if (lspClosePromise.current) await lspClosePromise.current;
      if (lspOpenPromise.current) await lspOpenPromise.current.catch(() => undefined);
      if (!ownsDocument(model, epoch)) return false;
      const priorOpen = lspOpenPromise.current;
      const attachmentId = lspAttachmentId.current;
      const languageId = model.getLanguageId();
      const send = async (): Promise<DesktopLspServerState | null> => {
        const opening = lspOpenPromise.current;
        const version = saved?.version ?? model.getVersionId();
        const state = await lspDocument({
          kind,
          projectPath,
          relPath,
          languageId,
          version,
          content: saved?.content ?? model.getValue(),
          ...(attachmentId ? { attachmentId } : {}),
        });
        if (!ownsDocument(model, epoch)) return null;
        if (opening !== lspOpenPromise.current) return state;
        // didSave reports disk contents; only didOpen and didChange replace the server's buffer.
        if (state.available && !saved) lspLastVersion.current = version;
        acceptLspState(state, languageId);
        return state;
      };

      // A feed can announce a ready server before this editor has opened its buffer.
      if (lspReady.current && lspLastVersion.current !== -1) {
        if (kind === 'change' && model.getVersionId() === lspLastVersion.current) return true;
        const state = await send();
        if (!state || !ownsDocument(model, epoch)) return false;
        if (state.available || state.status !== 'stopped') return state.available;
      } else {
        if (Date.now() < lspReopenAt.current) return false;
        lspReopenAt.current = Date.now() + 5_000;
      }

      const opening = lspOpenPromise.current;
      const recovery =
        opening && opening !== priorOpen ? opening : openAttachedDocument(model, languageId, epoch, attachmentId);
      const opened = await recovery.catch(() => null);
      if (!opened?.available || !ownsDocument(model, epoch)) return false;
      if (kind === 'change' && model.getVersionId() === lspLastVersion.current) return true;
      return Boolean((await send())?.available);
    },
    [acceptLspState, api, openAttachedDocument, ownsDocument, projectPath, readModel, relPath]
  );

  // biome-ignore lint/correctness/useExhaustiveDependencies: `api` is the bridge object; its methods are read at call time.
  const requestLsp = useCallback(
    async (method: DesktopLspRequestMethod, params: Record<string, unknown> = {}): Promise<unknown> => {
      const model = readModel();
      const lspRequest = api?.lspRequest;
      if (!model || !lspRequest || !(await syncLsp('change'))) return undefined;
      const epoch = lspAttachmentEpoch.current;
      if (!ownsDocument(model, epoch) || lspLastVersion.current === -1) return undefined;
      const response = await lspRequest({
        projectPath,
        relPath,
        languageId: model.getLanguageId(),
        method,
        params,
      });
      if (!ownsDocument(model, epoch)) return undefined;
      if (!response.available && response.status === 'stopped') {
        lspReady.current = false;
        lspLastVersion.current = -1;
        lspReopenAt.current = 0;
        return undefined;
      }
      return response.available && response.status !== 'error' ? response.result : undefined;
    },
    [api, ownsDocument, readModel, projectPath, relPath, syncLsp]
  );

  const applyWorkspaceEdit = useCallback(
    async (edit: unknown, confirmationLabel?: string): Promise<boolean> => {
      try {
        onLanguageError('');
        return await applyLspWorkspaceEdit(graphContextRef.current, edit, confirmationLabel);
      } catch (reason) {
        onLanguageError(reason);
        return false;
      }
    },
    [graphContextRef, onLanguageError]
  );

  const updateOutline = useCallback(async (): Promise<void> => {
    const model = readModel();
    if (!model || model.isDisposed?.() || !mountedRef.current) return;
    const raw = await requestLsp('textDocument/documentSymbol');
    if (!mountedRef.current || model.isDisposed?.()) return;
    const converted = lspDocumentSymbols(model, raw, graphContextRef.current);
    if (converted.outline.length) {
      publishOutline(model.uri.toString(), converted.outline);
      return;
    }
    if (!codeGraph) {
      publishOutline(model.uri.toString(), []);
      return;
    }
    try {
      const rows = parseCodeGraphSymbols(await codeGraph('outline', relPath));
      if (!mountedRef.current || model.isDisposed?.()) return;
      publishOutline(model.uri.toString(), codeGraphOutlineItems(model, graphContextRef.current, rows));
    } catch {
      if (!mountedRef.current || model.isDisposed?.()) return;
      publishOutline(model.uri.toString(), []);
    }
  }, [codeGraph, readModel, graphContextRef, publishOutline, relPath, requestLsp]);

  const invalidateAttachedDocument = useCallback(() => {
    lspAttachmentEpoch.current += 1;
    lspOpenPromise.current = null;
    lspEverOpened.current = false;
    lspReady.current = false;
    lspLastVersion.current = -1;
    lspReopenAt.current = 0;
  }, []);

  const attachOpenDocument = useCallback(
    (model: import('monaco-editor').editor.ITextModel, reuseAttachmentId = false) => {
      const languageId = model.getLanguageId();
      invalidateAttachedDocument();
      const epoch = lspAttachmentEpoch.current;
      const attachmentId = (reuseAttachmentId && lspAttachmentId.current) || createLspAttachmentId();
      lspAttachmentId.current = attachmentId;
      lspLanguageId.current = languageId;
      const priorClose = lspClosePromise.current;
      const runOpen = () => openAttachedDocument(model, languageId, epoch, attachmentId);
      const opened = priorClose ? priorClose.then(runOpen) : runOpen();
      void opened
        .then((state) => {
          if (state && ownsDocument(model, epoch)) void updateOutline();
        })
        .catch(() => {
          if (epoch === lspAttachmentEpoch.current) lspReady.current = false;
        });
    },
    [invalidateAttachedDocument, openAttachedDocument, ownsDocument, updateOutline]
  );

  // biome-ignore lint/correctness/useExhaustiveDependencies: `api` is the bridge object; its methods are read at call time.
  const resyncAfterReconnect = useCallback(() => {
    if (!lspAttached.current || !activeRef.current || !api?.lspDocument) return;
    const model = readModel();
    if (!model || model.isDisposed?.()) return;
    attachOpenDocument(model, true);
  }, [api, attachOpenDocument, readModel]);

  const resyncRef = useRef(resyncAfterReconnect);
  resyncRef.current = resyncAfterReconnect;

  /** Detaches the open document and tells the server to close it once any
   *  in-flight open has settled. */
  // biome-ignore lint/correctness/useExhaustiveDependencies: `api` is the bridge object; its methods are read at call time.
  const closeAttachedDocument = useCallback(
    (model: import('monaco-editor').editor.ITextModel) => {
      lspAttached.current = false;
      const pendingOpen = lspOpenPromise.current;
      const wasOpened = lspEverOpened.current;
      const attachmentId = lspAttachmentId.current;
      const languageId = lspLanguageId.current || model.getLanguageId();
      const version = model.getVersionId();
      lspAttachmentId.current = '';
      invalidateAttachedDocument();
      const closeWork = Promise.resolve(pendingOpen)
        .then(
          (state) => wasOpened || Boolean(state?.available),
          () => wasOpened
        )
        .then((shouldClose) => {
          if (!shouldClose) return;
          return api?.lspDocument?.({
            kind: 'close',
            projectPath,
            relPath,
            languageId,
            version,
            ...(attachmentId ? { attachmentId } : {}),
          });
        })
        .catch(() => undefined);
      lspClosePromise.current = closeWork;
      void closeWork.finally(() => {
        if (lspClosePromise.current === closeWork) lspClosePromise.current = null;
      });
    },
    [api, invalidateAttachedDocument, projectPath, relPath]
  );

  /** Runs `run` with the LSP document open, transiently opening and closing it
   *  when a background tab formats during Save All. */
  // biome-ignore lint/correctness/useExhaustiveDependencies: `api` is the bridge object; its methods are read at call time.
  const withLspDocument = useCallback(
    async <T>(run: () => Promise<T>): Promise<T> => {
      const model = readModel();
      if (!model || model.isDisposed?.() || !mountedRef.current || !api?.lspDocument || lspAttached.current) {
        return run();
      }
      lspBackgroundUses.current += 1;
      let openedHere = false;
      let epoch = 0;
      try {
        if (lspClosePromise.current) await lspClosePromise.current.catch(() => undefined);
        if (!mountedRef.current || model.isDisposed?.()) return await run();
        if (!lspAttached.current) {
          openedHere = true;
          lspAttached.current = true;
          epoch = ++lspAttachmentEpoch.current;
          const attachmentId = createLspAttachmentId();
          const languageId = model.getLanguageId();
          lspAttachmentId.current = attachmentId;
          lspEverOpened.current = false;
          lspLanguageId.current = languageId;
          await openAttachedDocument(model, languageId, epoch, attachmentId);
        }
        return await run();
      } finally {
        lspBackgroundUses.current = Math.max(0, lspBackgroundUses.current - 1);
        if (openedHere && lspAttached.current) {
          if (lspBackgroundUses.current === 0 && !activeRef.current) {
            closeAttachedDocument(model);
          } else if (lspAttachmentEpoch.current === epoch && activeRef.current && lspReady.current) {
            void updateOutline();
          }
        }
      }
    },
    [api, closeAttachedDocument, openAttachedDocument, readModel, updateOutline]
  );

  useEffect(() => {
    mountedRef.current = true;
    const lost = () => {
      if (linkInterrupted.current) return;
      linkInterrupted.current = true;
      invalidateAttachedDocument();
    };
    const resume = () => {
      linkInterrupted.current = false;
      resyncRef.current();
    };
    const remote = currentRemoteConnectionState();
    const local = localCoreLink();
    linkInterrupted.current = remote !== null ? remote === 'reconnecting' : local === 'opening' || local === 'failed';
    const stop =
      remote !== null
        ? subscribeRemoteConnectionState(() => {
            // Same-connection wake also passes through syncing, without releasing the document.
            if (currentRemoteConnectionState() === 'reconnecting') lost();
          })
        : subscribeLocalCoreLink(() => {
            if (localCoreLink() !== 'open') lost();
            else if (linkInterrupted.current) resume();
          });
    if (remote !== null) window.addEventListener(REMOTE_RECONNECTED_EVENT, resume);
    return () => {
      mountedRef.current = false;
      stop();
      if (remote !== null) window.removeEventListener(REMOTE_RECONNECTED_EVENT, resume);
    };
  }, [invalidateAttachedDocument]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `modelUri` re-runs the attach when the editor swaps models; `api` is the bridge object.
  useEffect(() => {
    const model = readModel();
    if (!model || model.isDisposed?.() || !api?.lspDocument) return;
    if (active) {
      if (lspAttached.current) return;
      lspAttached.current = true;
      attachOpenDocument(model);
      return;
    }
    if (!lspAttached.current || lspBackgroundUses.current > 0) return;
    closeAttachedDocument(model);
  }, [active, api, attachOpenDocument, closeAttachedDocument, modelUri, projectPath, readModel, relPath]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `api` is the bridge object; its methods are read at call time.
  const disposeLsp = useCallback(
    (model: import('monaco-editor').editor.ITextModel | null | undefined) => {
      if (lspChangeTimer.current !== null) window.clearTimeout(lspChangeTimer.current);
      if (outlineTimer.current !== null) window.clearTimeout(outlineTimer.current);
      for (const disposable of languageDisposables.current.splice(0)) disposable.dispose();
      if (!model) {
        lspAttached.current = false;
        invalidateAttachedDocument();
        return;
      }
      clearActiveEditorDocument(model.uri.toString());
      if (!lspAttached.current || !api?.lspDocument) {
        invalidateAttachedDocument();
        return;
      }
      closeAttachedDocument(model);
    },
    [api, closeAttachedDocument, invalidateAttachedDocument]
  );

  return {
    modelUri,
    setModelUri,
    lspReady,
    lspCapabilities,
    lspChangeTimer,
    outlineTimer,
    languageDisposables,
    lspMarkerSignature,
    publishOutline,
    acceptLspState,
    syncLsp,
    requestLsp,
    withLspDocument,
    applyWorkspaceEdit,
    updateOutline,
    disposeLsp,
  };
}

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

type EditorInstance = import('monaco-editor').editor.IStandaloneCodeEditor;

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

  // biome-ignore lint/correctness/useExhaustiveDependencies: `api` is the bridge object; its methods are read at call time.
  const openAttachedDocument = useCallback(
    (
      model: import('monaco-editor').editor.ITextModel,
      languageId: string,
      epoch: number,
      attachmentId: string
    ): Promise<DesktopLspServerState | null> => {
      if (!api?.lspDocument) return Promise.resolve(null);
      const opening = api.lspDocument({
        kind: 'open',
        projectPath,
        relPath,
        languageId,
        version: model.getVersionId(),
        content: model.getValue(),
        attachmentId,
      });
      lspOpenPromise.current = opening;
      return opening.then((state) => {
        if (epoch !== lspAttachmentEpoch.current || !lspAttached.current) return null;
        acceptLspState(state, languageId);
        if (state.available) {
          lspEverOpened.current = true;
          lspLastVersion.current = model.getVersionId();
        }
        return state;
      });
    },
    [acceptLspState, api, projectPath, relPath]
  );

  // biome-ignore lint/correctness/useExhaustiveDependencies: `api` is the bridge object; its methods are read at call time.
  const syncLsp = useCallback(
    async (kind: 'change' | 'save' = 'change'): Promise<boolean> => {
      const model = readModel();
      if (!model || !api?.lspDocument) return false;
      if (lspOpenPromise.current) await lspOpenPromise.current.catch(() => undefined);
      if (!lspReady.current) {
        if (!lspAttached.current || Date.now() < lspReopenAt.current) return false;
        lspReopenAt.current = Date.now() + 5_000;
        const epoch = lspAttachmentEpoch.current;
        if (!lspAttachmentId.current) lspAttachmentId.current = createLspAttachmentId();
        try {
          const state = await openAttachedDocument(model, model.getLanguageId(), epoch, lspAttachmentId.current);
          return Boolean(state?.available);
        } catch {
          return false;
        }
      }
      const version = model.getVersionId();
      if (kind === 'change' && version === lspLastVersion.current) return true;
      const attachmentId = lspAttachmentId.current;
      const state = await api.lspDocument({
        kind,
        projectPath,
        relPath,
        languageId: model.getLanguageId(),
        version,
        content: model.getValue(),
        ...(attachmentId ? { attachmentId } : {}),
      });
      acceptLspState(state, model.getLanguageId());
      if (state.available) {
        lspEverOpened.current = true;
        lspLastVersion.current = version;
      }
      return state.available;
    },
    [acceptLspState, api, readModel, projectPath, relPath]
  );

  // biome-ignore lint/correctness/useExhaustiveDependencies: `api` is the bridge object; its methods are read at call time.
  const requestLsp = useCallback(
    async (method: DesktopLspRequestMethod, params: Record<string, unknown> = {}): Promise<unknown> => {
      const model = readModel();
      if (!model || !api?.lspRequest || !(await syncLsp('change'))) return undefined;
      const response = await api.lspRequest({
        projectPath,
        relPath,
        languageId: model.getLanguageId(),
        method,
        params,
      });
      return response.available && response.status !== 'error' ? response.result : undefined;
    },
    [api, readModel, projectPath, relPath, syncLsp]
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
    if (!model) return;
    const raw = await requestLsp('textDocument/documentSymbol');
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
      const rows = parseCodeGraphSymbols(await codeGraph('symbols', relPath));
      publishOutline(model.uri.toString(), codeGraphOutlineItems(model, graphContextRef.current, rows));
    } catch {
      publishOutline(model.uri.toString(), []);
    }
  }, [codeGraph, readModel, graphContextRef, publishOutline, relPath, requestLsp]);

  /** Detaches the open document and tells the server to close it once any
   *  in-flight open has settled. */
  // biome-ignore lint/correctness/useExhaustiveDependencies: `api` is the bridge object; its methods are read at call time.
  const closeAttachedDocument = useCallback(
    (model: import('monaco-editor').editor.ITextModel) => {
      lspAttached.current = false;
      lspAttachmentEpoch.current += 1;
      const pendingOpen = lspOpenPromise.current;
      const wasOpened = lspEverOpened.current;
      const attachmentId = lspAttachmentId.current;
      const languageId = lspLanguageId.current || model.getLanguageId();
      const version = model.getVersionId();
      lspOpenPromise.current = null;
      lspAttachmentId.current = '';
      lspEverOpened.current = false;
      lspReady.current = false;
      lspLastVersion.current = -1;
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
    [api, projectPath, relPath]
  );

  /** Runs `run` with the LSP document open, transiently opening and closing it
   *  when a background tab formats during Save All. */
  // biome-ignore lint/correctness/useExhaustiveDependencies: `api` is the bridge object; its methods are read at call time.
  const withLspDocument = useCallback(
    async <T>(run: () => Promise<T>): Promise<T> => {
      const model = readModel();
      if (!model || !api?.lspDocument || lspAttached.current) return run();
      lspBackgroundUses.current += 1;
      let openedHere = false;
      let epoch = 0;
      try {
        if (lspClosePromise.current) await lspClosePromise.current.catch(() => undefined);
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
        if (openedHere && lspAttachmentEpoch.current === epoch && lspAttached.current) {
          if (lspBackgroundUses.current === 0 && !activeRef.current) {
            closeAttachedDocument(model);
          } else if (activeRef.current && lspReady.current) {
            void updateOutline();
          }
        }
      }
    },
    [api, closeAttachedDocument, openAttachedDocument, readModel, updateOutline]
  );

  // biome-ignore lint/correctness/useExhaustiveDependencies: `modelUri` re-runs the attach when the editor swaps models; `api` is the bridge object.
  useEffect(() => {
    const model = readModel();
    if (!model || !api?.lspDocument) return;
    const languageId = model.getLanguageId();
    if (active) {
      if (lspAttached.current) return;
      lspAttached.current = true;
      const epoch = ++lspAttachmentEpoch.current;
      const attachmentId = createLspAttachmentId();
      lspAttachmentId.current = attachmentId;
      lspEverOpened.current = false;
      lspLanguageId.current = languageId;
      const priorClose = lspClosePromise.current;
      void Promise.resolve(priorClose)
        .catch(() => undefined)
        .then(() => {
          if (epoch !== lspAttachmentEpoch.current || !lspAttached.current) return null;
          return openAttachedDocument(model, languageId, epoch, attachmentId);
        })
        .then((state) => {
          if (state) void updateOutline();
        })
        .catch(() => {
          if (epoch === lspAttachmentEpoch.current) lspReady.current = false;
        });
      return;
    }
    if (!lspAttached.current || lspBackgroundUses.current > 0) return;
    closeAttachedDocument(model);
  }, [
    active,
    api,
    closeAttachedDocument,
    modelUri,
    openAttachedDocument,
    projectPath,
    readModel,
    relPath,
    updateOutline,
  ]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `api` is the bridge object; its methods are read at call time.
  const disposeLsp = useCallback(
    (model: import('monaco-editor').editor.ITextModel | null | undefined) => {
      if (lspChangeTimer.current !== null) window.clearTimeout(lspChangeTimer.current);
      if (outlineTimer.current !== null) window.clearTimeout(outlineTimer.current);
      for (const disposable of languageDisposables.current.splice(0)) disposable.dispose();
      if (!model) return;
      clearActiveEditorDocument(model.uri.toString());
      if (!lspAttached.current || !api?.lspDocument) return;
      closeAttachedDocument(model);
    },
    [api, closeAttachedDocument]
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

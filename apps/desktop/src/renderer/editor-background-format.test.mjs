import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import test from 'node:test';
import React, { act, useRef } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

const formatProviders = new Map();
const fakeMonaco = {
  MarkerSeverity: { Error: 8, Warning: 4, Info: 2, Hint: 1 },
  languages: {
    registerDocumentFormattingEditProvider(languageId, provider) {
      formatProviders.set(languageId, provider);
      return { dispose() {} };
    },
    registerDocumentRangeFormattingEditProvider: () => ({ dispose() {} }),
    registerOnTypeFormattingEditProvider: () => ({ dispose() {} }),
    registerTypeDefinitionProvider: () => ({ dispose() {} }),
    registerDeclarationProvider: () => ({ dispose() {} }),
    registerImplementationProvider: () => ({ dispose() {} }),
    registerCallHierarchyProvider: () => ({ dispose() {} }),
    registerDocumentHighlightProvider: () => ({ dispose() {} }),
    registerSignatureHelpProvider: () => ({ dispose() {} }),
    registerInlayHintsProvider: () => ({ dispose() {} }),
    registerCodeLensProvider: () => ({ dispose() {} }),
    registerRenameProvider: () => ({ dispose() {} }),
    registerCodeActionProvider: () => ({ dispose() {} }),
    registerLinkProvider: () => ({ dispose() {} }),
    registerColorProvider: () => ({ dispose() {} }),
    registerFoldingRangeProvider: () => ({ dispose() {} }),
    registerSelectionRangeProvider: () => ({ dispose() {} }),
    registerLinkedEditingRangeProvider: () => ({ dispose() {} }),
    registerDocumentSemanticTokensProvider: () => ({ dispose() {} }),
    registerDefinitionProvider: () => ({ dispose() {} }),
    registerReferenceProvider: () => ({ dispose() {} }),
    registerHoverProvider: () => ({ dispose() {} }),
    registerDocumentSymbolProvider: () => ({ dispose() {} }),
    registerCompletionItemProvider: () => ({ dispose() {} }),
    CompletionItemKind: {},
    SymbolKind: { Function: 11 },
    InlayHintKind: { Type: 1, Parameter: 2 },
    DocumentHighlightKind: { Text: 0, Read: 1, Write: 2 },
  },
  editor: {
    create(_el, { model }) {
      return {
        getAction(id) {
          if (id !== 'editor.action.formatDocument') return null;
          return {
            async run() {
              const provider = formatProviders.get(model.getLanguageId());
              if (!provider) return;
              const edits = await provider.provideDocumentFormattingEdits(model, { tabSize: 2, insertSpaces: true });
              for (const edit of edits ?? []) model.applyEdit(edit.text);
            },
          };
        },
        setModel() {},
        dispose() {},
      };
    },
    registerCommand: () => ({ dispose() {} }),
    getModels: () => [],
  },
  Uri: {
    file: (value) => ({ toString: () => `file://${value}` }),
    parse: (value) => ({ toString: () => value }),
  },
  Range: class Range {
    constructor(a, b, c, d) {
      this.startLineNumber = a;
      this.startColumn = b;
      this.endLineNumber = c;
      this.endColumn = d;
    }
  },
  Position: class Position {
    constructor(line, col) {
      this.lineNumber = line;
      this.column = col;
    }
  },
};

globalThis.__bgFormatFakeMonaco = fakeMonaco;
registerHooks({
  resolve(specifier, context, next) {
    if (specifier === './monaco-setup') {
      return {
        url: 'data:text/javascript,export const monaco = globalThis.__bgFormatFakeMonaco;',
        shortCircuit: true,
      };
    }
    if (specifier === './monaco-language-loader') {
      return {
        url: 'data:text/javascript,export const ensureMonacoLanguage = async () => {};',
        shortCircuit: true,
      };
    }
    return next(specifier, context);
  },
});

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body><main></main></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  actEnvironment: false,
});
test.after(() => {
  restore();
  delete globalThis.__bgFormatFakeMonaco;
});
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const { graphContextsByModel } = await import('./editor-graph-context.ts');
const { formatEditorDocumentForSave } = await import('./editor-pane-session-format.ts');
const { useEditorFileSession } = await import('./use-editor-file-session.ts');
const { useEditorLspSession } = await import('./use-editor-lsp-session.ts');

const flush = () => act(async () => new Promise((resolve) => setImmediate(resolve)));

test('Save All formats a background tab whose LSP document was closed, then closes it again', async () => {
  const lspEvents = [];
  const writes = [];
  let lspOpen = false;
  let text = 'const x = 1;\n';
  let version = 1;
  const uri = 'file:///C:/Project/demo/bg.ts';
  const model = {
    uri: { toString: () => uri },
    getLanguageId: () => 'typescript',
    getVersionId: () => version,
    getValue: () => text,
    setValue(next) {
      text = next;
      version += 1;
    },
    applyEdit(next) {
      text = next;
      version += 1;
    },
  };

  window.mixdogDesktop = {
    readProjectFile: async () => ({ content: 'const x = 1;\n', mtimeMs: 1, binary: false, tooLarge: false }),
    writeProjectFile: async (...args) => {
      writes.push(args);
      return { mtimeMs: 2 };
    },
    writeEditorBackup: async () => {},
    deleteEditorBackup: async () => {},
    lspDocument: async (input) => {
      lspEvents.push({ kind: input.kind, content: input.content });
      if (input.kind === 'open') lspOpen = true;
      if (input.kind === 'close') lspOpen = false;
      return {
        available: true,
        capabilities: { formatting: true },
      };
    },
    lspRequest: async (input) => {
      lspEvents.push({ method: input.method, open: lspOpen });
      if (input.method === 'textDocument/formatting') {
        assert.equal(lspOpen, true, 'LSP document must be open when formatting a background tab');
        return {
          available: true,
          status: 'ok',
          result: [
            {
              range: { start: { line: 0, character: 0 }, end: { line: 0, character: 99 } },
              newText: 'const x = 2;\n',
            },
          ],
        };
      }
      return { available: true, status: 'ok', result: [] };
    },
  };

  let saveHandle;
  let editorRefOut;
  function Harness({ active }) {
    const editorRef = useRef(null);
    editorRefOut = editorRef;
    const modelRef = useRef(model);
    const callHierarchyContextKey = useRef(null);
    const graphContextRef = useRef({ projectPath: 'C:/Project/demo', relPath: 'bg.ts' });
    const syncLspRef = useRef(async () => false);
    const withLspDocumentRef = useRef((run) => run());

    const file = useEditorFileSession({
      editorRef,
      modelRef,
      formatDocument: () => formatEditorDocumentForSave(editorRef, modelRef, (run) => withLspDocumentRef.current(run)),
      projectPath: 'C:/Project/demo',
      relPath: 'bg.ts',
      active,
      editorSettings: { formatOnSave: true },
      notifyReady() {},
      onDirty() {},
      onSaveHandle(handle) {
        if (handle) saveHandle = handle;
      },
      syncLspRef,
    });
    const lsp = useEditorLspSession({
      editorRef,
      modelRef,
      graphContextRef,
      callHierarchyContextKey,
      projectPath: 'C:/Project/demo',
      relPath: 'bg.ts',
      active,
      onOutline() {},
      onLanguageError() {},
    });
    syncLspRef.current = lsp.syncLsp;
    withLspDocumentRef.current = lsp.withLspDocument;
    graphContextRef.current = {
      projectPath: 'C:/Project/demo',
      relPath: 'bg.ts',
      requestLsp: lsp.requestLsp,
      lspCapabilities: lsp.lspCapabilities.current ?? undefined,
    };
    graphContextsByModel.set(uri, graphContextRef);
    void file;
    return null;
  }

  const root = createRoot(document.querySelector('main'));
  try {
    // Open tab as active so LSP opens and claims formatting capability.
    await act(async () => root.render(React.createElement(Harness, { active: true })));
    await flush();
    assert.equal(lspOpen, true);

    // Edit buffer and switch away: tab is now in the background and closes its LSP doc.
    text = 'const  x=2';
    version += 1;
    editorRefOut.current = null;
    await act(async () => root.render(React.createElement(Harness, { active: false })));
    await flush();
    assert.equal(lspOpen, false, 'background tab closed its LSP document');

    lspEvents.length = 0;
    // Save All saves the background tab with format-on-save enabled.
    await act(async () => assert.equal(await saveHandle.save(), true));
    await flush();

    assert.equal(writes.length, 1);
    assert.equal(writes[0][2], 'const x = 2;\n', 'background tab is formatted before writing');
    assert.equal(lspOpen, false, 'transient background LSP document is closed after formatting');
    assert.deepEqual(
      lspEvents.map((entry) => entry.kind ?? entry.method),
      ['open', 'textDocument/formatting', 'close']
    );
  } finally {
    graphContextsByModel.delete(uri);
    await act(async () => root.unmount());
    delete window.mixdogDesktop;
  }
});

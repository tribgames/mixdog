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
window.mixdogCorePort = {};

const { graphContextsByModel } = await import('./editor-graph-context.ts');
const { formatEditorDocumentForSave } = await import('./editor-pane-session-format.ts');
const { createRendererConnection } = await import('./core-direct/renderer-connection.ts');
const { CONNECTION_REATTACHED_EVENT } = await import('./desktop-connection.ts');
const { watchLocalCoreLink } = await import('./local-core-link.ts');
watchLocalCoreLink({ status: 'ready', onState: () => () => {} });
const { clearRemoteConnectionState, REMOTE_CONNECTION_READY_EVENT, setRemoteConnectionState } = await import(
  './remote-connection-state.ts'
);
const { useEditorFileSession } = await import('./use-editor-file-session.ts');
const { useEditorLspSession } = await import('./use-editor-lsp-session.ts');

const flush = () => act(async () => new Promise((resolve) => setImmediate(resolve)));

function fakeProtocolClient() {
  const listeners = new Set();
  const storeListeners = new Set();
  return {
    status: { state: 'ready' },
    store: {
      sections: () => [],
      section: () => undefined,
      appFeed: () => ({ epoch: 'e1' }),
      subscribe(listener) {
        storeListeners.add(listener);
        return () => storeListeners.delete(listener);
      },
    },
    call: async () => ({}),
    notify: () => undefined,
    subscribeApp: async () => undefined,
    resumeThread: async () => ({}),
    unsubscribeThread: async () => undefined,
    respond: () => undefined,
    pendingServerRequests: () => [],
    on(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    close: async () => undefined,
    emit(event) {
      if (event.type === 'status') this.status = event.status;
      for (const listener of [...listeners]) listener(event);
    },
  };
}

function createFakeModel(uri, initialText) {
  let text = initialText;
  let version = 1;
  let disposed = false;
  return {
    uri: { toString: () => uri },
    getLanguageId: () => 'typescript',
    getVersionId: () => version,
    getValue: () => text,
    isDisposed: () => disposed,
    setValue(next) {
      text = next;
      version += 1;
    },
    applyEdit(next) {
      text = next;
      version += 1;
    },
    dispose() {
      disposed = true;
    },
  };
}

/** Models the server explicit-attachment ownership contract: only `open` establishes
 *  ownership for an attachmentId; `change`/`save` without ownership return stopped;
 *  `lspRequest` reads synced buffer when open, else disk text. */
function createStrictLspServer({ diskText }) {
  const owners = new Map();
  const events = [];
  let serverText = diskText;
  return {
    events,
    owners,
    releaseAllOwners() {
      owners.clear();
      serverText = diskText;
    },
    async lspDocument(input) {
      events.push({
        kind: input.kind,
        version: input.version,
        content: input.content,
        attachmentId: input.attachmentId,
      });
      const id = input.attachmentId ?? '';
      if (input.kind === 'open') {
        owners.set(id, true);
        serverText = input.content ?? diskText;
        return { available: true, status: 'ready', capabilities: { hover: true, formatting: true } };
      }
      if (input.kind === 'close') {
        owners.delete(id);
        if (owners.size === 0) serverText = diskText;
        return { available: true, status: 'ready', capabilities: { hover: true, formatting: true } };
      }
      if (id && !owners.has(id)) {
        return { available: false, status: 'stopped' };
      }
      if (input.kind === 'change') {
        serverText = input.content ?? serverText;
      }
      return { available: true, status: 'ready', capabilities: { hover: true, formatting: true } };
    },
    async lspRequest(input) {
      const readText = owners.size > 0 ? serverText : diskText;
      events.push({ method: input.method, readText, openCount: owners.size });
      return { available: true, status: 'ok', result: { text: readText } };
    },
  };
}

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

function mountEditor(model) {
  let session;
  const root = createRoot(document.querySelector('main'));
  function Harness({ active }) {
    const projectPath = 'C:/Project/demo';
    const relPath = model.uri.toString().split('/').at(-1);
    session = useEditorLspSession({
      editorRef: useRef(null),
      modelRef: useRef(model),
      graphContextRef: useRef({ projectPath, relPath }),
      callHierarchyContextKey: useRef(null),
      projectPath,
      relPath,
      active,
      onOutline() {},
      onLanguageError() {},
    });
    return null;
  }
  return {
    async render(active) {
      await act(async () => root.render(React.createElement(Harness, { active })));
      return session;
    },
    unmount: () => act(async () => root.unmount()),
  };
}

async function startConnection() {
  let client;
  const connection = createRendererConnection({ open: async () => (client = fakeProtocolClient()) });
  watchLocalCoreLink(connection);
  await connection.start();
  return {
    connection,
    status: (state) => client.emit({ type: 'status', status: { state } }),
  };
}

test('local and SSH core-direct reconnect resync active unsaved buffer once before unchanged-version requests', async () => {
  const diskText = 'const x = 1;\n';
  const unsavedText = 'const x = 2; // unsaved\n';
  const server = createStrictLspServer({ diskText });
  const uri = 'file:///C:/Project/demo/local-reconnect.ts';
  const model = createFakeModel(uri, diskText);

  const { connection, status } = await startConnection();
  window.mixdogDesktop = server;
  const editor = mountEditor(model);
  try {
    const lspApi = await editor.render(true);
    assert.equal(server.owners.size, 1);
    const initialAttachmentId = server.events.find((entry) => entry.kind === 'open')?.attachmentId;
    model.setValue(unsavedText);
    await act(async () => assert.equal(await lspApi.syncLsp('change'), true));
    assert.equal((await lspApi.requestLsp('textDocument/hover'))?.text, unsavedText);
    const recoveries = {
      ladder: async () => {
        status('reconnecting');
        model.setValue('temporary offline paste');
        await lspApi.syncLsp('change');
        assert.equal(server.events.length, 0, 'offline edits must not enqueue opens ahead of reconnect');
        model.setValue(unsavedText);
        lspApi.acceptLspState({ available: true, status: 'ready', capabilities: { hover: true } }, 'typescript');
        status('ready');
        window.dispatchEvent(new window.Event(CONNECTION_REATTACHED_EVENT));
      },
      replacement: () => connection.reopen(),
      ssh: () => {
        status('closed');
        return connection.ensureOpen();
      },
    };
    for (const [path, recover] of Object.entries(recoveries)) {
      server.events.length = 0;
      server.releaseAllOwners();
      await act(async () => recover());
      const opens = server.events.filter((entry) => entry.kind === 'open');
      assert.equal(opens.length, 1, path);
      assert.equal(opens[0].content, unsavedText, path);
      assert.equal(opens[0].attachmentId, initialAttachmentId, path);
      assert.equal((await lspApi.requestLsp('textDocument/hover'))?.text, unsavedText, path);
    }
  } finally {
    await editor.unmount();
    await connection.close();
    delete window.mixdogDesktop;
  }
});

test('relay reconnect resyncs active unsaved buffer once while same-connection wake preserves close ownership', async () => {
  const diskText = 'const r = 1;\n';
  const unsavedText = 'const r = 2; // remote unsaved\n';
  const server = createStrictLspServer({ diskText });
  const uri = 'file:///C:/Project/demo/remote-reconnect.ts';
  const model = createFakeModel(uri, diskText);

  window.mixdogDesktop = server;
  const editor = mountEditor(model);
  try {
    setRemoteConnectionState('connected');
    const lspApi = await editor.render(true);

    model.setValue(unsavedText);
    await act(async () => assert.equal(await lspApi.syncLsp('change'), true));
    const initialAttachmentId = server.events.find((entry) => entry.kind === 'open')?.attachmentId;

    // 1. Same-connection wake (phone-boot.ts:486-514, 554): connected -> syncing -> connected
    //    without a disconnect must neither reopen nor forget the owner owed a didClose.
    server.events.length = 0;
    await act(async () => {
      setRemoteConnectionState('syncing');
      setRemoteConnectionState('connected');
      window.dispatchEvent(new window.Event(REMOTE_CONNECTION_READY_EVENT));
    });
    await flush();
    assert.deepEqual(server.events, [], 'same-connection wake syncing does not reopen');
    assert.equal((await lspApi.requestLsp('textDocument/hover'))?.text, unsavedText);

    // Same-session background suspend -> resumed() (connected -> connecting -> connected) also preserves ownership.
    server.events.length = 0;
    await act(async () => {
      setRemoteConnectionState('connecting');
      setRemoteConnectionState('connected');
    });
    await flush();
    assert.deepEqual(server.events, [], 'same-session suspend/resume does not reopen');

    await editor.render(false);
    assert.deepEqual(
      server.events.map((entry) => entry.kind),
      ['close'],
      'same-connection wake/resume preserved owner so deactivation still sends didClose'
    );
    assert.equal(server.owners.size, 0);

    await editor.render(true);
    const reopenedAttachmentId = server.events.filter((entry) => entry.kind === 'open').at(-1)?.attachmentId;
    assert.equal(server.owners.size, 1);

    // 2. Real phone-boot.ts relay disconnect (reconnecting) + onSynced burst.
    server.events.length = 0;
    await act(async () => {
      setRemoteConnectionState('reconnecting');
      server.releaseAllOwners();
      setRemoteConnectionState('syncing');
      setRemoteConnectionState('connected');
      window.dispatchEvent(new window.Event(REMOTE_CONNECTION_READY_EVENT));
      window.dispatchEvent(new window.Event('mixdog:remote-reconnected'));
    });
    await flush();

    const hoverAfterRelay = await lspApi.requestLsp('textDocument/hover');
    assert.equal(hoverAfterRelay?.text, unsavedText, 'relay reconnect resynced unsaved buffer');
    const relayOpens = server.events.filter((entry) => entry.kind === 'open');
    assert.equal(relayOpens.length, 1, 'onSynced burst triggers a single fresh open');
    assert.equal(relayOpens[0].content, unsavedText);
    assert.equal(relayOpens[0].attachmentId, reopenedAttachmentId, 'active attachment keeps stable attachmentId');
    assert.ok(initialAttachmentId && reopenedAttachmentId);
  } finally {
    clearRemoteConnectionState();
    await editor.unmount();
    delete window.mixdogDesktop;
  }
});

test('reconnect never reopens inactive, disposed, or unmounted editors and discards stale async replies', async () => {
  const diskText = 'const s = 1;\n';
  const uri = 'file:///C:/Project/demo/lifecycle.ts';
  const model = createFakeModel(uri, diskText);

  const { connection, status } = await startConnection();

  const events = [];
  let pendingChange = null;
  let pendingRequest = null;
  window.mixdogDesktop = {
    lspDocument: async (input) => {
      events.push({
        kind: input.kind,
        version: input.version,
        content: input.content,
        attachmentId: input.attachmentId,
      });
      if (input.kind === 'change' && pendingChange) {
        const deferred = pendingChange;
        pendingChange = null;
        return deferred.promise;
      }
      return { available: true, status: 'ready', capabilities: { hover: true } };
    },
    lspRequest: async (input) => {
      events.push({ method: input.method });
      if (input.method === 'textDocument/hover' && pendingRequest) {
        const deferred = pendingRequest;
        pendingRequest = null;
        return deferred.promise;
      }
      return { available: true, status: 'ok', result: { fresh: true } };
    },
  };

  const editor = mountEditor(model);
  let unmounted = false;
  try {
    const lspApi = await editor.render(true);

    // 1. Stale in-flight hover request and stale in-flight change from before reconnect must be ignored.
    const staleRequest = Promise.withResolvers();
    pendingRequest = staleRequest;
    const staleHoverPromise = lspApi.requestLsp('textDocument/hover');
    await flush();

    model.setValue('const s = 2; // edit before drop\n');
    const staleChange = Promise.withResolvers();
    pendingChange = staleChange;
    const staleChangePromise = lspApi.syncLsp('change');
    await flush();

    events.length = 0;
    status('reconnecting');
    // Resolve stale hover with stale disk result and stale change with available: true while disconnected.
    staleRequest.resolve({ available: true, status: 'ok', result: { stale: true } });
    staleChange.resolve({ available: true, status: 'ready', capabilities: { hover: true } });
    assert.equal(await staleHoverPromise, undefined, 'old in-flight lspRequest reply across disconnect is discarded');
    assert.equal(await staleChangePromise, false, 'old in-flight change reply across disconnect is discarded');

    await act(async () => status('ready'));
    assert.equal(
      events.filter((entry) => entry.kind === 'open').length,
      1,
      'stale change reply did not prevent fresh open on reconnect'
    );

    events.length = 0;
    status('reconnecting');
    await editor.render(false);
    await act(async () => {
      status('ready');
      window.dispatchEvent(new window.Event('mixdog:remote-reconnected'));
      window.dispatchEvent(new window.Event(CONNECTION_REATTACHED_EVENT));
    });
    await flush();
    assert.deepEqual(events, [], 'inactive editor sends neither open nor close on reconnect');

    await editor.render(true);
    model.setValue('const s = 3; // before dispose\n');
    const lateStoppedChange = Promise.withResolvers();
    pendingChange = lateStoppedChange;
    const changeBeforeDispose = lspApi.syncLsp('change');
    await flush();

    events.length = 0;
    await act(async () => {
      lspApi.disposeLsp(model);
    });
    await flush();
    assert.deepEqual(
      events.map((entry) => entry.kind),
      ['close']
    );

    events.length = 0;
    lateStoppedChange.resolve({ available: false, status: 'stopped' });
    assert.equal(await changeBeforeDispose, false);
    await act(async () => {
      status('reconnecting');
      status('ready');
      window.dispatchEvent(new window.Event('mixdog:remote-reconnected'));
    });
    await flush();
    assert.deepEqual(events, [], 'disposed editor is never reopened by late stopped change or reconnect');

    await editor.render(false);
    await editor.render(true);
    events.length = 0;
    await editor.unmount();
    unmounted = true;
    await act(async () => {
      status('reconnecting');
      status('ready');
      window.dispatchEvent(new window.Event('mixdog:remote-reconnected'));
    });
    await flush();
    assert.deepEqual(events, [], 'unmounted editor is never reopened on reconnect');
  } finally {
    if (!unmounted) await editor.unmount();
    await connection.close();
    delete window.mixdogDesktop;
  }
});

test('lost explicit attachment on change or save reopens current buffer and preserves didSave semantics', async () => {
  const diskText = 'const k = 1;\n';
  const server = createStrictLspServer({ diskText });
  const uri = 'file:///C:/Project/demo/server-restart.ts';
  const model = createFakeModel(uri, diskText);

  window.mixdogDesktop = server;
  const editor = mountEditor(model);
  try {
    const lspApi = await editor.render(true);
    assert.equal(server.owners.size, 1);

    // Server restarts and loses attachment ownership without a transport reconnect.
    server.releaseAllOwners();
    server.events.length = 0;

    // 1. change returns { status: 'stopped', available: false } -> active editor sends fresh open with current buffer.
    const editedText = 'const k = 2; // edited after restart\n';
    model.setValue(editedText);
    await act(async () => assert.equal(await lspApi.syncLsp('change'), true));
    assert.deepEqual(
      server.events.map((entry) => entry.kind),
      ['change', 'open'],
      'stopped change triggers fresh open'
    );
    assert.equal(server.events[1].content, editedText);
    assert.equal((await lspApi.requestLsp('textDocument/hover'))?.text, editedText);

    // 2. Server restarts again before save -> save gets stopped -> fresh open followed by save (preserving didSave).
    server.releaseAllOwners();
    server.events.length = 0;
    const savedText = 'const k = 3; // saved after restart\n';
    model.setValue(savedText);
    await act(async () => assert.equal(await lspApi.syncLsp('save'), true));
    assert.deepEqual(
      server.events.map((entry) => entry.kind),
      ['save', 'open', 'save'],
      'stopped save triggers fresh open then delivers didSave'
    );
    assert.equal(server.events[1].content, savedText);
    assert.equal(server.events[2].content, savedText);
    assert.equal((await lspApi.requestLsp('textDocument/hover'))?.text, savedText);
  } finally {
    await editor.unmount();
    delete window.mixdogDesktop;
  }
});

test('overlapping stopped change and save share one reopen without marking later edits saved', async () => {
  const model = createFakeModel('file:///C:/Project/demo/recover.ts', 'original');
  const server = createStrictLspServer({ diskText: 'original' });
  const opening = Promise.withResolvers();
  const releaseOpen = Promise.withResolvers();
  const releaseSave = Promise.withResolvers();
  let restarting = false;
  window.mixdogDesktop = {
    lspRequest: server.lspRequest,
    async lspDocument(input) {
      const result = await server.lspDocument(input);
      if (restarting && input.kind === 'open') {
        opening.resolve();
        await releaseOpen.promise;
      }
      if (input.kind === 'save' && result.status === 'stopped') await releaseSave.promise;
      return result;
    },
  };
  const editor = mountEditor(model);
  try {
    const session = await editor.render(true);
    server.releaseAllOwners();
    server.events.length = 0;
    restarting = true;
    model.setValue('saved');
    await act(async () => {
      const change = session.syncLsp('change');
      const save = session.syncLsp('save');
      await opening.promise;
      model.setValue('not yet saved');
      releaseSave.resolve();
      releaseOpen.resolve();
      assert.deepEqual(await Promise.all([change, save]), [true, true]);
    });
    assert.equal(server.events.filter((e) => e.kind === 'open').length, 1);
    assert.deepEqual(
      server.events.filter((e) => e.kind === 'save').map((e) => e.content),
      ['saved', 'saved']
    );
    assert.equal((await session.requestLsp('textDocument/hover'))?.text, 'not yet saved');
  } finally {
    await editor.unmount();
    delete window.mixdogDesktop;
  }
});

test('a save that reopens a stopped server sends the saved text and leaves the next edit to change', async () => {
  const model = createFakeModel('file:///C:/Project/demo/edit.ts', 'original');
  const server = createStrictLspServer({ diskText: 'original' });
  window.mixdogDesktop = server;
  const editor = mountEditor(model);
  try {
    const session = await editor.render(true);
    server.releaseAllOwners();
    const send = server.lspDocument;
    server.lspDocument = async (input) => {
      if (input.kind === 'open') model.setValue('newer edit');
      return send(input);
    };
    model.setValue('on disk');
    await act(async () => assert.equal(await session.syncLsp('save'), true));
    assert.equal(server.events.at(-1).content, 'on disk');
    assert.equal((await session.requestLsp('textDocument/hover'))?.text, 'newer edit');
  } finally {
    await editor.unmount();
    delete window.mixdogDesktop;
  }
});

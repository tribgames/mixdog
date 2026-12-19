import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body><main></main></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'Event', 'Node', 'Element'],
  actEnvironment: false,
});
test.after(restore);
const { createRoot } = await import('react-dom/client');
const { useEditorSessionLoad } = await import('./editor-pane-session-load.ts');
const { _runIdleReclaimForTest } = await import('./idle-reclaim.ts');
const { enforceRendererCacheBudget, totalBudgetedChars } = await import('./renderer-cache-budget.ts');
const { createRemotePreviewApi, notifyMediaSessionChanged } = await import('./remote-file-preview.ts');
const { Position } = await import('monaco-editor/esm/vs/editor/common/core/position.js');
const { Selection } = await import('monaco-editor/esm/vs/editor/common/core/selection.js');
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

test('a media-session change refreshes an SVG preview URL without touching its unsaved source', async (t) => {
  let session = 1;
  let reads = 0;
  const api = {
    readProjectFile: async () => {
      reads += 1;
      return { content: '<svg>disk</svg>', mtimeMs: 1, binary: false, tooLarge: false, encoding: 'utf8' };
    },
    previewProjectFile: async () => ({
      url: `https://host.test/m?sid=${session}`,
      kind: 'image',
      mime: 'image/svg+xml',
      mtimeMs: 1,
      size: 1,
    }),
  };
  const model = {
    value: '<svg>disk</svg>',
    setValue(v) {
      this.value = v;
    },
    getValue() {
      return this.value;
    },
  };
  const ref = (current) => ({ current });
  let dirty = false;
  let previewState = null;
  const noop = () => undefined;
  const stable = {
    notifyReady: noop,
    readModel: () => model,
    markDirty: (d) => {
      dirty = d;
    },
    deleteBackup: async () => undefined,
    resetDocument: () => 0,
    setError: noop,
    setSaveError: noop,
    setRevertError: noop,
    setPreviewLoaded: noop,
    setPreviewError: noop,
    setRecovery: noop,
    setDiskChanged: noop,
    setContentRevision: noop,
    setDocumentPreview: noop,
    setDocumentError: noop,
    setDocumentOfficeMissing: noop,
  };
  function Probe() {
    const [preview, setPreview] = React.useState(null);
    previewState = preview;
    const [load, setLoad] = React.useState(null);
    const refs = React.useRef({
      loaded: ref(false),
      readOnly: ref(false),
      mtime: ref(0),
      disk: ref(''),
      text: ref(''),
      generation: ref(0),
    });
    useEditorSessionLoad({
      ...stable,
      api,
      projectPath: '/p',
      relPath: 'a.svg',
      loadedRef: refs.current.loaded,
      readOnlyRef: refs.current.readOnly,
      savedMtime: refs.current.mtime,
      savedDiskText: refs.current.disk,
      savedText: refs.current.text,
      documentGeneration: refs.current.generation,
      load,
      preview,
      documentPreview: null,
      error: '',
      setLoad,
      setPreview,
    });
    return null;
  }
  const root = createRoot(document.querySelector('main'));
  t.after(async () => {
    await act(async () => root.unmount());
  });
  const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 10)));
  await act(async () => root.render(React.createElement(Probe)));
  await settle();
  assert.equal(previewState.url, 'https://host.test/m?sid=1');
  model.value = '<svg>unsaved</svg>';
  dirty = true;
  const readsBefore = reads;
  session = 2;
  await act(async () => notifyMediaSessionChanged());
  await settle();
  assert.equal(previewState.url, 'https://host.test/m?sid=2');
  assert.equal(model.value, '<svg>unsaved</svg>');
  assert.equal(dirty, true);
  assert.equal(reads, readsBefore, 'the source is not read again');
});

test('only the newest renewal of a preview sets its URL, whichever answers last', async (t) => {
  const renewals = [];
  const api = {
    readProjectFile: async () => ({ content: '<svg/>', mtimeMs: 1, binary: false, tooLarge: false, encoding: 'utf8' }),
    previewProjectFile: () => {
      const url = `https://host.test/m?sid=${renewals.length + 1}`;
      const answer = () => ({ url, kind: 'image', mime: 'image/svg+xml', mtimeMs: 1, size: 1 });
      if (!renewals.length) {
        renewals.push(null);
        return Promise.resolve(answer());
      }
      return new Promise((resolve) => renewals.push(() => resolve(answer())));
    },
  };
  const model = { value: '<svg/>', setValue() {}, getValue: () => '<svg/>' };
  const ref = (current) => ({ current });
  const noop = () => undefined;
  let previewState = null;
  let session = null;
  const stable = {
    notifyReady: noop,
    readModel: () => model,
    markDirty: noop,
    deleteBackup: async () => undefined,
    resetDocument: () => 0,
    setError: noop,
    setSaveError: noop,
    setRevertError: noop,
    setPreviewLoaded: noop,
    setPreviewError: noop,
    setRecovery: noop,
    setDiskChanged: noop,
    setContentRevision: noop,
    setDocumentPreview: noop,
    setDocumentError: noop,
    setDocumentOfficeMissing: noop,
  };
  function Probe() {
    const [preview, setPreview] = React.useState(null);
    previewState = preview;
    const [load, setLoad] = React.useState(null);
    const refs = React.useRef({
      loaded: ref(false),
      readOnly: ref(false),
      mtime: ref(0),
      disk: ref(''),
      text: ref(''),
      generation: ref(0),
    });
    session = useEditorSessionLoad({
      ...stable,
      api,
      projectPath: '/p',
      relPath: 'b.svg',
      loadedRef: refs.current.loaded,
      readOnlyRef: refs.current.readOnly,
      savedMtime: refs.current.mtime,
      savedDiskText: refs.current.disk,
      savedText: refs.current.text,
      documentGeneration: refs.current.generation,
      load,
      preview,
      documentPreview: null,
      error: '',
      setLoad,
      setPreview,
    });
    return null;
  }
  const root = createRoot(document.querySelector('main'));
  t.after(async () => {
    await act(async () => root.unmount());
  });
  const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 10)));
  await act(async () => root.render(React.createElement(Probe)));
  await settle();
  assert.equal(previewState.url, 'https://host.test/m?sid=1');
  // A renewal is out when the connection changes again: the change starts a second one.
  await act(async () => notifyMediaSessionChanged());
  const older = session.renewPreview();
  await act(async () => notifyMediaSessionChanged());
  await settle();
  assert.equal(renewals.length, 4, 'three renewals out');
  let olderSettled = false;
  void older.then(() => {
    olderSettled = true;
  });
  await act(async () => renewals[3]());
  await settle();
  assert.equal(previewState.url, 'https://host.test/m?sid=4');
  await act(async () => {
    renewals[1]();
    renewals[2]();
  });
  await settle();
  assert.equal(
    previewState.url,
    'https://host.test/m?sid=4',
    'an older renewal answering last never replaces the newest URL'
  );
  assert.equal(olderSettled, true, 'a replaced renewal settles with the newest one');
});

test('a 50 MiB over-budget preview stays pinned across idle reclaim, backgrounding, and budget trim before React commits', async (t) => {
  _runIdleReclaimForTest();
  await Promise.resolve();
  const origCreate = URL.createObjectURL;
  const origRevoke = URL.revokeObjectURL;
  const prevVisibility = Object.getOwnPropertyDescriptor(document, 'visibilityState');
  let seq = 0;
  const revoked = [];
  URL.createObjectURL = () => `blob:50m-${++seq}`;
  URL.revokeObjectURL = (value) => {
    revoked.push(value);
  };
  let visibility = 'visible';
  Object.defineProperty(document, 'visibilityState', {
    configurable: true,
    get: () => visibility,
  });
  t.after(() => {
    _runIdleReclaimForTest();
    URL.createObjectURL = origCreate;
    URL.revokeObjectURL = origRevoke;
    if (prevVisibility) Object.defineProperty(document, 'visibilityState', prevVisibility);
    else delete document.visibilityState;
  });

  const fiftyMiB = 50 * 1024 * 1024;
  const chunk = Buffer.alloc(16).toString('base64');
  let fetchCount = 0;
  let releaseRange;
  const rangeStarted = new Promise((resolve) => {
    releaseRange = resolve;
  });
  let gateResolve;
  const remoteApi = createRemotePreviewApi(async (method) => {
    if (method === 'previewProjectFile') {
      fetchCount += 1;
      return { kind: 'image', mime: 'image/png', mtimeMs: 1, size: fiftyMiB };
    }
    releaseRange();
    await new Promise((resolve) => {
      gateResolve = resolve;
    });
    return { data: chunk, mime: 'image/png', offset: 0, size: 16, mtimeMs: 1 };
  });

  const noop = () => undefined;
  const ref = (current) => ({ current });
  let previewState = null;
  let commitDeferredPreview = null;
  let settledPreviewResult = null;
  const settledPromise = new Promise((resolve) => {
    settledPreviewResult = resolve;
  });

  const stable = {
    notifyReady: noop,
    readModel: () => null,
    markDirty: noop,
    deleteBackup: async () => undefined,
    resetDocument: () => 0,
    setError: noop,
    setSaveError: noop,
    setRevertError: noop,
    setPreviewLoaded: noop,
    setPreviewError: noop,
    setRecovery: noop,
    setDiskChanged: noop,
    setContentRevision: noop,
    setDocumentPreview: noop,
    setDocumentError: noop,
    setDocumentOfficeMissing: noop,
    setDocumentPassword: noop,
  };

  function Probe() {
    const [preview, setPreviewState] = React.useState(null);
    previewState = preview;
    const [load, setLoad] = React.useState(null);
    const refs = React.useRef({
      loaded: ref(false),
      readOnly: ref(false),
      mtime: ref(0),
      disk: ref(''),
      text: ref(''),
      generation: ref(0),
    });
    const setPreview = React.useCallback((next) => {
      if (next && !commitDeferredPreview) {
        commitDeferredPreview = () => setPreviewState(next);
        settledPreviewResult(next);
        return;
      }
      setPreviewState(next);
    }, []);
    useEditorSessionLoad({
      ...stable,
      api: remoteApi,
      projectPath: '/p',
      relPath: 'huge.png',
      loadedRef: refs.current.loaded,
      readOnlyRef: refs.current.readOnly,
      savedMtime: refs.current.mtime,
      savedDiskText: refs.current.disk,
      savedText: refs.current.text,
      documentGeneration: refs.current.generation,
      load,
      preview,
      documentPreview: null,
      error: '',
      setLoad,
      setPreview,
    });
    return null;
  }

  const beforeChars = totalBudgetedChars();
  const root = createRoot(document.querySelector('main'));
  let unmounted = false;
  t.after(async () => {
    if (!unmounted) await act(async () => root.unmount());
  });

  await act(async () => root.render(React.createElement(Probe)));
  await rangeStarted;
  let resolved;
  await act(async () => {
    gateResolve();
    resolved = await settledPromise;
  });
  assert.equal(resolved.url, 'blob:50m-1');
  assert.equal(previewState, null, 'React has not yet committed setPreview(result)');

  // Delay past multiple macrotasks and hammer every eviction path before React commits.
  await new Promise((resolve) => setTimeout(resolve, 15));
  enforceRendererCacheBudget();
  _runIdleReclaimForTest();
  visibility = 'hidden';
  document.dispatchEvent(new window.Event('visibilitychange'));
  visibility = 'visible';
  document.dispatchEvent(new window.Event('visibilitychange'));
  assert.deepEqual(
    revoked,
    [],
    'synchronous handoff lease pins the 50 MiB blob across budget trim, idle reclaim, and backgrounding before commit'
  );

  // Commit the preview into React and confirm no duplicate download occurs.
  await act(async () => {
    commitDeferredPreview();
  });
  await act(async () => new Promise((resolve) => setTimeout(resolve, 15)));
  assert.equal(previewState?.url, 'blob:50m-1');
  assert.deepEqual(revoked, [], '50 MiB blob remains live after commit');
  assert.equal(fetchCount, 1, '50 MiB preview is not re-downloaded after handoff to React');

  // Unmounting releases the active lease and immediately enforces the 24M cap.
  unmounted = true;
  await act(async () => root.unmount());
  assert.deepEqual(revoked, ['blob:50m-1'], 'unmounting immediately revokes the over-budget 50 MiB blob');
  assert.equal(totalBudgetedChars() - beforeChars, 0, 'retained chars return to baseline after unmount');
});

test('reloading a clean buffer after a disk change applies an undoable edit and keeps cursor, selection and scroll', async (t) => {
  let disk = 'line1\nline2\nline3 with more text\nline4';
  let mtime = 1;
  const api = {
    readProjectFile: async () => ({
      content: disk,
      mtimeMs: mtime,
      binary: false,
      tooLarge: false,
      encoding: 'utf8',
    }),
  };

  let setValueCalls = 0;
  let value = '';
  const undoStack = [];
  const splitLines = (text) => text.split(/\r\n|\r|\n/);
  const model = {
    getValue: () => value,
    setValue(next) {
      setValueCalls += 1;
      value = next;
      undoStack.length = 0;
    },
    getEOL: () => '\n',
    pushEOL() {},
    getLineCount: () => splitLines(value).length,
    // ITextModel.validatePosition: a line past the end clamps to the end of the last line.
    validatePosition({ lineNumber, column }) {
      const lines = splitLines(value);
      if (lineNumber < 1) return new Position(1, 1);
      if (lineNumber > lines.length) return new Position(lines.length, lines[lines.length - 1].length + 1);
      return new Position(lineNumber, Math.min(Math.max(1, column), lines[lineNumber - 1].length + 1));
    },
    getFullModelRange: () => {
      const lines = splitLines(value);
      return {
        startLineNumber: 1,
        startColumn: 1,
        endLineNumber: lines.length,
        endColumn: lines[lines.length - 1].length + 1,
      };
    },
    pushStackElement() {},
    pushEditOperations(beforeCursorState, edits, cursorStateComputer) {
      const previous = value;
      value = edits[0].text;
      const after = cursorStateComputer?.([]) ?? null;
      undoStack.push({ previous, beforeCursorState, after });
      return after;
    },
    undo() {
      const step = undoStack.pop();
      if (!step) return;
      value = step.previous;
    },
  };

  let selections = [new Selection(3, 10, 4, 4)];
  let scroll = { scrollTop: 180, scrollLeft: 24 };
  const editor = {
    getModel: () => model,
    getSelections: () => selections,
    setSelections(next) {
      selections = next;
    },
    getPosition: () => selections[0].getPosition(),
    setPosition(next) {
      selections = [Selection.fromPositions(next)];
    },
    getScrollTop: () => scroll.scrollTop,
    getScrollLeft: () => scroll.scrollLeft,
    setScrollPosition(next) {
      scroll = { ...scroll, ...next };
    },
  };

  const ref = (current) => ({ current });
  let reloadFn;
  const noop = () => undefined;
  const stable = {
    notifyReady: noop,
    readModel: () => model,
    markDirty: noop,
    deleteBackup: async () => undefined,
    resetDocument: () => 0,
    setError: noop,
    setSaveError: noop,
    setRevertError: noop,
    setPreviewLoaded: noop,
    setPreviewError: noop,
    setRecovery: noop,
    setDiskChanged: noop,
    setContentRevision: noop,
    setDocumentPreview: noop,
    setDocumentError: noop,
    setDocumentOfficeMissing: noop,
    setDocumentPassword: noop,
  };

  function Probe() {
    const [load, setLoad] = React.useState(null);
    const [preview, setPreview] = React.useState(null);
    const refs = React.useRef({
      editor: ref(editor),
      loaded: ref(false),
      readOnly: ref(false),
      mtime: ref(0),
      disk: ref(''),
      text: ref(''),
      generation: ref(0),
    });
    const session = useEditorSessionLoad({
      ...stable,
      api,
      projectPath: '/p',
      relPath: 'note.txt',
      editorRef: refs.current.editor,
      loadedRef: refs.current.loaded,
      readOnlyRef: refs.current.readOnly,
      savedMtime: refs.current.mtime,
      savedDiskText: refs.current.disk,
      savedText: refs.current.text,
      documentGeneration: refs.current.generation,
      load,
      preview,
      documentPreview: null,
      error: '',
      setLoad,
      setPreview,
    });
    reloadFn = session.reload;
    return null;
  }

  const root = createRoot(document.querySelector('main'));
  t.after(async () => {
    await act(async () => root.unmount());
  });
  const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 10)));
  await act(async () => root.render(React.createElement(Probe)));
  await settle();
  assert.equal(model.getValue(), disk);

  // Seed prior undo history before the external disk edit arrives.
  undoStack.push({ previous: 'earlier user text', beforeCursorState: [], after: null });
  const setValueAfterInitial = setValueCalls;

  // Disk file shrinks to 2 short lines; clean buffer reloads.
  disk = 'short1\nhi';
  mtime = 2;
  await act(async () => reloadFn());
  await settle();

  assert.equal(model.getValue(), 'short1\nhi');
  assert.equal(setValueCalls, setValueAfterInitial, 'clean-buffer reload must not call setValue');
  assert.deepEqual(
    selections.map(({ selectionStartLineNumber, selectionStartColumn, positionLineNumber, positionColumn }) => ({
      selectionStartLineNumber,
      selectionStartColumn,
      positionLineNumber,
      positionColumn,
    })),
    [{ selectionStartLineNumber: 2, selectionStartColumn: 3, positionLineNumber: 2, positionColumn: 3 }],
    'cursor and selection stay clamped to the shorter reloaded text'
  );
  assert.deepEqual(scroll, { scrollTop: 180, scrollLeft: 24 }, 'scroll position is preserved');

  // Undoing reverses the reload and keeps earlier undo history intact.
  model.undo();
  assert.equal(model.getValue(), 'line1\nline2\nline3 with more text\nline4');
  model.undo();
  assert.equal(model.getValue(), 'earlier user text');
});

test('a paired device downloading a preview whole sees its bytes and can cancel it', async (t) => {
  window.mixdogRemoteServer = 'https://relay.test';
  t.after(() => {
    delete window.mixdogRemoteServer;
  });
  let download = null;
  const api = {
    previewProjectFile: (_project, _rel, _token, options) => {
      download = options;
      return new Promise((_resolve, reject) =>
        options.signal.addEventListener('abort', () => reject(new DOMException('Cancelled', 'AbortError')))
      );
    },
  };
  const ref = (current) => ({ current });
  const noop = () => undefined;
  const errors = [];
  let session = null;
  // The same callbacks every render, as the editor's own are: a new one would load the file again.
  const stable = {
    notifyReady: noop,
    readModel: () => null,
    markDirty: noop,
    deleteBackup: async () => undefined,
    resetDocument: () => 0,
    setError: (notice) => errors.push(notice),
    setSaveError: noop,
    setRevertError: noop,
    setPreviewLoaded: noop,
    setPreviewError: noop,
    setRecovery: noop,
    setDiskChanged: noop,
    setContentRevision: noop,
    setDocumentPreview: noop,
    setDocumentError: noop,
    setDocumentOfficeMissing: noop,
    setDocumentPassword: noop,
  };
  function Probe() {
    const [load, setLoad] = React.useState(null);
    const [preview, setPreview] = React.useState(null);
    const refs = React.useRef({
      loaded: ref(false),
      readOnly: ref(false),
      mtime: ref(0),
      disk: ref(''),
      text: ref(''),
      generation: ref(0),
    });
    session = useEditorSessionLoad({
      ...stable,
      api,
      projectPath: '/p',
      relPath: 'clip.mp4',
      loadedRef: refs.current.loaded,
      readOnlyRef: refs.current.readOnly,
      savedMtime: refs.current.mtime,
      savedDiskText: refs.current.disk,
      savedText: refs.current.text,
      documentGeneration: refs.current.generation,
      load,
      preview,
      documentPreview: null,
      error: '',
      setLoad,
      setPreview,
    });
    return null;
  }
  const root = createRoot(document.querySelector('main'));
  t.after(async () => {
    await act(async () => root.unmount());
  });
  await act(async () => root.render(React.createElement(Probe)));
  assert.ok(download?.signal, 'the download is handed its stop');
  await act(async () => download.onProgress(2048, 8192));
  assert.deepEqual(session.previewDownload, { received: 2048, total: 8192 });
  await act(async () => session.cancelPreview());
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  assert.equal(download.signal.aborted, true);
  assert.equal(session.previewDownload, null);
  assert.equal(errors.at(-1), 'Cancelled');
});

test('a reload whose line endings changed on disk leaves the buffer equal to the disk text', async () => {
  const { replaceEditorModelText } = await import('./editor-pane-session-load.ts');
  // Like the real buffer: an edit's text is rewritten to the buffer's own line endings.
  const buffer = (initial, initialEol) => {
    let eol = initialEol;
    let value = initial;
    const withEol = (text) => text.replace(/\r\n|\r|\n/g, eol);
    return {
      getValue: () => value,
      getEOL: () => eol,
      pushEOL(sequence) {
        eol = sequence === 1 ? '\r\n' : '\n';
        value = withEol(value);
      },
      getFullModelRange: () => ({}),
      pushStackElement() {},
      pushEditOperations(_before, edits) {
        value = withEol(edits[0].text);
        return null;
      },
    };
  };

  const toLf = buffer('a\r\nb\r\n', '\r\n');
  replaceEditorModelText(toLf, 'a\nb\nc\n');
  assert.equal(toLf.getValue(), 'a\nb\nc\n', 'a CRLF file an agent rewrote as LF');

  const toCrlf = buffer('a\nb\n', '\n');
  replaceEditorModelText(toCrlf, 'a\r\nb\r\nc\r\n');
  assert.equal(toCrlf.getValue(), 'a\r\nb\r\nc\r\n', 'an LF file rewritten as CRLF');

  const oneLine = buffer('a\r\nb', '\r\n');
  replaceEditorModelText(oneLine, 'single line');
  assert.equal(oneLine.getEOL(), '\r\n', 'text without a line break keeps the buffer line ending');
});

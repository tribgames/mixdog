import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { waitFor } from './test-support/wait-for.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body><main></main></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['navigator', 'HTMLElement', 'Event', 'Node', 'Element', 'MouseEvent', 'KeyboardEvent', 'UIEvent'],
  actEnvironment: false,
});
test.after(restore);
window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
const { createRoot } = await import('react-dom/client');
const { useEditorSessionLoad } = await import('./editor-pane-session-load.ts');
const { notifyMediaSessionChanged } = await import('./remote-file-preview.ts');
const { Range } = await import('monaco-editor/esm/vs/editor/common/core/range.js');
const { Selection } = await import('monaco-editor/esm/vs/editor/common/core/selection.js');
const { editorOn, textModel } = await import('./test-support/editor-text-model.mjs');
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
  await act(async () => root.render(React.createElement(Probe)));
  await waitFor(() => previewState?.url === 'https://host.test/m?sid=1');
  assert.equal(previewState.url, 'https://host.test/m?sid=1');
  model.value = '<svg>unsaved</svg>';
  dirty = true;
  const readsBefore = reads;
  session = 2;
  await act(async () => notifyMediaSessionChanged());
  await waitFor(() => previewState.url === 'https://host.test/m?sid=2');
  assert.equal(previewState.url, 'https://host.test/m?sid=2');
  assert.equal(model.value, '<svg>unsaved</svg>');
  assert.equal(dirty, true);
  assert.equal(reads, readsBefore, 'the source is not read again');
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
  const model = textModel('');
  const setValue = model.setValue.bind(model);
  model.setValue = (next) => {
    setValueCalls += 1;
    setValue(next);
  };
  const editor = editorOn(model, { selections: [new Selection(3, 10, 4, 4)], scrollTop: 180, scrollLeft: 24 });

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
  await act(async () => root.render(React.createElement(Probe)));
  await waitFor(() => model.getValue() === disk);
  assert.equal(model.getValue(), disk);

  // Seed prior undo history before the external disk edit arrives.
  const opened = disk;
  model.pushEditOperations([], [{ range: new Range(4, 6, 4, 6), text: '!' }], () => null);
  const setValueAfterInitial = setValueCalls;

  // Disk file shrinks to 2 short lines; clean buffer reloads.
  disk = 'short1\nhi';
  mtime = 2;
  await act(async () => reloadFn());
  await waitFor(() => model.getValue() === 'short1\nhi');

  assert.equal(model.getValue(), 'short1\nhi');
  assert.equal(setValueCalls, setValueAfterInitial, 'clean-buffer reload must not call setValue');
  assert.deepEqual(
    editor.selections.map(String),
    ['[2,3 -> 2,3]'],
    'cursor and selection stay clamped to the shorter reloaded text'
  );
  assert.deepEqual(editor.scroll, { scrollTop: 180, scrollLeft: 24 }, 'scroll position is preserved');

  // Undoing reverses the reload and keeps earlier undo history intact.
  model.undo();
  assert.equal(model.getValue(), `${opened}!`);
  model.undo();
  assert.equal(model.getValue(), opened);
});

test('a file rewritten on disk edits only the lines that differ, and the view and cursor stay on their text', async () => {
  const { replaceEditorModelText } = await import('./editor-pane-session-load.ts');
  const lines = Array.from({ length: 200 }, (_, index) => `line ${index + 1}`);
  const open = (scrollTop) => {
    const model = textModel(lines.join('\n'));
    const changes = [];
    model.onDidChangeContent((event) =>
      changes.push(...event.changes.map(({ range, text }) => [Range.lift(range).toString(), text]))
    );
    return { model, changes, editor: editorOn(model, { selections: [new Selection(60, 3, 60, 5)], scrollTop }) };
  };
  const reload = ({ model, editor }, next) => replaceEditorModelText(model, next.join('\n'), editor);

  // Three lines added above the view.
  const above = open(1010);
  reload(above, ['a', 'b', 'c', ...lines]);
  assert.deepEqual(above.changes, [['[1,1 -> 1,1]', 'a\nb\nc\n']]);
  assert.equal(above.editor.scroll.scrollTop, 1070);
  assert.equal(above.editor.selections[0].toString(), '[63,3 -> 63,5]');

  // Lines taken out above it and one changed below it, in one write.
  const both = open(1010);
  const next = [...lines.slice(10, 99), 'changed', ...lines.slice(100)];
  reload(both, next);
  assert.equal(both.model.getValue(), next.join('\n'));
  assert.deepEqual(both.changes.map(([range]) => range).sort(), ['[1,1 -> 11,1]', '[100,1 -> 101,1]']);
  assert.equal(both.editor.scroll.scrollTop, 810);
  assert.equal(both.editor.selections[0].toString(), '[50,3 -> 50,5]');

  // One changed line under the view, and one added at the end.
  const below = open(1010);
  reload(below, [...lines.slice(0, 99), 'changed', ...lines.slice(100)]);
  assert.deepEqual(below.changes, [['[100,1 -> 101,1]', 'changed\n']]);
  reload(below, [...lines.slice(0, 99), 'changed', ...lines.slice(100), 'last']);
  assert.deepEqual(below.changes[1], ['[200,9 -> 200,9]', '\nlast']);
  assert.equal(below.editor.scroll.scrollTop, 1010);

  // A view at the start of the file stays at its start.
  const start = open(0);
  reload(start, ['a', ...lines]);
  assert.equal(start.editor.scroll.scrollTop, 0);
});

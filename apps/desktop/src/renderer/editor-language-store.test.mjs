import assert from 'node:assert/strict';
import test from 'node:test';

// No desktop bridge: the store must learn the server state from the editor.
globalThis.window = {};
const {
  bindEditorModelLanguageStore,
  getEditorLanguageSnapshot,
  setActiveEditorDocument,
  setActiveEditorPosition,
  subscribeEditorLanguageStore,
} = await import('./editor-language-store.ts');

test('a cursor move publishes the position without rebuilding problems or recomputing bound markers', () => {
  let diagnostics;
  globalThis.window.mixdogDesktop = {
    subscribeLspDiagnostics: (listener) => {
      diagnostics = listener;
      return () => {};
    },
    subscribeLspStatus: () => () => {},
  };
  getEditorLanguageSnapshot();
  const project = '/cursor-move';
  const relPath = 'src/a.ts';
  const uri = 'file:///cursor-move/src/a.ts';
  let signatureChecks = 0;
  let markerWrites = 0;
  let signature = '';
  const binding = bindEditorModelLanguageStore({
    projectPath: project,
    relPath,
    uri,
    getLanguageId: () => 'typescript',
    isDisposed: () => false,
    acceptLspState: () => {},
    lspMarkerSignature: {
      get current() {
        signatureChecks += 1;
        return signature;
      },
      set current(next) {
        signature = next;
      },
    },
    setMarkers: () => {
      markerWrites += 1;
    },
  });
  let notified = 0;
  const unsubscribe = subscribeEditorLanguageStore(() => {
    notified += 1;
  });
  try {
    diagnostics({
      projectPath: project,
      relPath,
      uri,
      server: 'ts',
      diagnostics: [{ message: 'e', range: { start: { line: 0, character: 0 }, end: { line: 0, character: 1 } } }],
    });
    setActiveEditorDocument({ projectPath: project, relPath, uri, languageId: 'typescript' });
    const before = getEditorLanguageSnapshot();
    const writesBefore = markerWrites;
    const checksBefore = signatureChecks;
    const notifiedBefore = notified;

    setActiveEditorPosition(uri, 7, 3);
    setActiveEditorPosition(uri, 8, 1);
    const after = getEditorLanguageSnapshot();
    assert.equal(notified, notifiedBefore + 2, 'position readers are told at once');
    assert.equal(after.activeLine, 8);
    assert.equal(after.activeColumn, 1);
    assert.equal(after.problems, before.problems);
    assert.equal(after.statuses, before.statuses);
    assert.equal(signatureChecks, checksBefore, 'bound editors recompute no marker signature');
    assert.equal(markerWrites, writesBefore);

    diagnostics({
      projectPath: project,
      relPath,
      uri,
      server: 'ts',
      diagnostics: [{ message: 'e2', range: { start: { line: 1, character: 0 }, end: { line: 1, character: 1 } } }],
    });
    assert.notEqual(getEditorLanguageSnapshot().problems, after.problems);
    assert.equal(markerWrites, writesBefore + 1, 'a diagnostics change still reaches the markers');
  } finally {
    unsubscribe();
    binding.dispose();
  }
});

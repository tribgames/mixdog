import assert from 'node:assert/strict';
import test from 'node:test';
import { createMonacoWorkerLifecycle } from './monaco-worker-lifecycle.ts';

test('Monaco language and editor workers stop when no editor surface is mounted and restart on wake', () => {
  const created = [];
  let editorStopped = 0;
  const defaultsByLabel = new Map();
  const makeDefaults = (label) => {
    const entry = {
      modeConfiguration: { diagnostics: true, completionItems: true },
      history: [],
      setModeConfiguration(next) {
        this.modeConfiguration = next;
        this.history.push(next);
      },
    };
    defaultsByLabel.set(label, entry);
    return entry;
  };
  for (const label of ['json', 'css', 'scss', 'less', 'html', 'handlebars', 'razor']) makeDefaults(label);

  const lifecycle = createMonacoWorkerLifecycle({
    factories: {
      editor: () => {
        const w = { kind: 'editor' };
        created.push(w);
        return w;
      },
      json: () => {
        const w = { kind: 'json' };
        created.push(w);
        return w;
      },
      css: () => {
        const w = { kind: 'css' };
        created.push(w);
        return w;
      },
      html: () => {
        const w = { kind: 'html' };
        created.push(w);
        return w;
      },
    },
    getLanguageDefaults: (label) => defaultsByLabel.get(label),
    stopEditorWorker: () => {
      editorStopped += 1;
    },
  });

  lifecycle.createWorker('editorWorkerService');
  lifecycle.createWorker('json');
  lifecycle.createWorker('css');
  assert.deepEqual(
    created.map((w) => w.kind),
    ['editor', 'json', 'css']
  );

  // Last editor unmounts: active language services pause diagnostics (stopping their workers) and editor worker stops.
  lifecycle.stopWorkers();
  assert.equal(editorStopped, 1);
  assert.equal(defaultsByLabel.get('json').modeConfiguration.diagnostics, false);
  assert.equal(defaultsByLabel.get('css').modeConfiguration.diagnostics, false);
  assert.equal(defaultsByLabel.get('html').history.length, 0, 'never-started language services stay untouched');
  assert.equal(lifecycle.activeLabels.size, 0);

  // Opening a new editor wakes paused language services and starts fresh workers on demand.
  lifecycle.wakeWorkers();
  assert.equal(defaultsByLabel.get('json').modeConfiguration.diagnostics, true);
  assert.equal(defaultsByLabel.get('css').modeConfiguration.diagnostics, true);
  lifecycle.createWorker('html');
  lifecycle.createWorker('editorWorkerService');
  lifecycle.stopWorkers();
  assert.equal(editorStopped, 2);
  assert.equal(defaultsByLabel.get('html').modeConfiguration.diagnostics, false);
});

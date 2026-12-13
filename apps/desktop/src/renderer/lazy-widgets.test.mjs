import assert from 'node:assert/strict';
import { test } from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><head></head><body></body></html>',
  actEnvironment: false,
});
test.after(() => restore());

const widgets = await import('./lazy-widgets.ts');

function intentHost(t) {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const saved = { setTimeout: window.setTimeout, clearTimeout: window.clearTimeout };
  window.setTimeout = setTimeout;
  window.clearTimeout = clearTimeout;
  window.__mixdogDesktopRevealed = true;
  const loads = [];
  const savedLoad = widgets.editorPaneModule.load;
  widgets.editorPaneModule.load = () => {
    loads.push('editor');
    return new Promise(() => {});
  };
  const fetches = [];
  widgets._setEditorChunkFetchForTest?.(async () => {
    fetches.push('editor');
  });
  t.after(() => {
    Object.assign(window, saved);
    widgets.editorPaneModule.load = savedLoad;
  });
  return { loads, fetches };
}

test('hovering a file only downloads the editor chunks; opening it evaluates them', (t) => {
  const { loads, fetches } = intentHost(t);
  widgets.scheduleEditorPanePrefetch();
  t.mock.timers.tick(1_000);
  assert.deepEqual(loads, [], 'a hover never evaluates the editor graph');
  assert.deepEqual(fetches, ['editor']);
  void widgets.prefetchEditorPane();
  assert.deepEqual(loads, ['editor'], 'an open does');
});

test('hovering or focusing a file tab only downloads the editor; activating the tab evaluates it', (t) => {
  const { loads, fetches } = intentHost(t);
  const file = { kind: 'file', projectPath: '/p', relPath: 'a.ts' };
  widgets.prefetchSurfaceForSelection(file, true);
  t.mock.timers.tick(1_000);
  assert.deepEqual(loads, [], 'a tab hover never evaluates the editor graph');
  assert.deepEqual(fetches, ['editor']);
  widgets.prefetchSurfaceForSelection(file);
  assert.deepEqual(loads, ['editor'], 'activation does');
});

test('leaving before the quiet time passes starts no download', (t) => {
  const { loads, fetches } = intentHost(t);
  widgets.scheduleEditorPanePrefetch();
  t.mock.timers.tick(100);
  widgets.cancelEditorPanePrefetch();
  t.mock.timers.tick(1_000);
  assert.deepEqual(fetches, []);
  widgets.scheduleEditorPanePrefetch();
  t.mock.timers.tick(1_000);
  assert.deepEqual(fetches, ['editor'], 'a later hover still downloads, once');
  assert.deepEqual(loads, []);
});

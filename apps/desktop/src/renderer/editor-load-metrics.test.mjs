import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

test('an editor reports readiness once, never again on rerender or after its pane closes', async (t) => {
  const { root, window } = installTestDom(t, { rootId: 'root' });
  const ready = [];
  window.mixdogDesktop = {
    perfLog(line) {
      if (line.startsWith('editor-load stage=interactive ')) ready.push(line);
    },
  };
  // The real shell owns the load; supply Monaco's ready signal without starting its browser-only engine.
  const hooks = registerHooks({
    resolve(specifier, context, next) {
      if (specifier === './EditorPane.lazy') {
        return { url: 'data:text/javascript,export default () => null', shortCircuit: true };
      }
      return next(specifier, context);
    },
  });
  t.after(() => hooks.deregister());
  const { ReadyEditorPane } = await import('./app-shell-components.tsx');
  const { takeEditorFileLoad } = await import('./editor-file-loader.ts');
  const { _runIdleReclaimForTest } = await import('./idle-reclaim.ts');
  const { reportEditorLoadStage } = await import('./renderer-load-metrics.ts');
  const render = (relPath, focused) =>
    act(async () => {
      root.render(React.createElement(ReadyEditorPane, { key: relPath, projectPath: '/p', relPath, focused }));
    });
  const complete = (relPath) => reportEditorLoadStage('/p', relPath, undefined, 'interactive', '', true);
  let reads = 0;
  window.mixdogDesktop.readProjectFile = async () => ({ content: `read ${++reads}` });
  await render('ready.ts', true);
  _runIdleReclaimForTest();
  const session = await takeEditorFileLoad(window.mixdogDesktop, '/p', 'ready.ts', undefined, true, true);
  assert.equal(session.file.content, 'read 1', 'the mounted cover keeps its read until the editor takes it');
  complete('ready.ts');
  assert.equal(ready.length, 1);
  await render('ready.ts', false);
  complete('ready.ts');
  await render('closed.md', true);
  await act(async () => root.render(null));
  complete('closed.md');
  assert.equal(ready.length, 1);
});

test('failed and idle unclaimed editor reads stop holding boot and the next open reads fresh content', async (t) => {
  installTestDom(t);
  const { createBootSurfaceBarrier } = await import('./boot-metrics.ts');
  const { primeEditorFileLoad, takeEditorFileLoad } = await import('./editor-file-loader.ts');
  const { _runIdleReclaimForTest } = await import('./idle-reclaim.ts');
  const barrier = createBootSurfaceBarrier();
  t.after(() => barrier.dispose());
  const api = {
    async readProjectFile() {
      throw new Error('unavailable');
    },
  };
  await assert.rejects(primeEditorFileLoad(api, '/p', 'failed.ts'), /unavailable/);
  assert.equal(barrier.getSnapshot().pending, 0);
  let content = 'initial';
  api.readProjectFile = async () => ({ content });
  await primeEditorFileLoad(api, '/p', 'unused.ts');
  _runIdleReclaimForTest();
  assert.equal(barrier.getSnapshot().pending, 0);
  content = 'changed';
  const loaded = await takeEditorFileLoad(api, '/p', 'unused.ts', undefined, true, true);
  assert.equal(loaded.file.content, 'changed');
});

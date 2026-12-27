import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';

import { createNativeFallback } from './native-fallback.ts';

/** The page `guest` in the pane of `s`; the clock is the test's. */
function scene(t, { picture = async () => ({ image: {} }), guest: page = {} } = {}) {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'] });
  const app = new EventEmitter();
  const logged = [];
  const ended = [];
  let shown = true;
  const fallback = createNativeFallback({
    app,
    views: {
      giveUp: () => {
        const viewers = shown ? ['s'] : [];
        shown = false;
        return viewers;
      },
      isShown: () => shown,
    },
    picture,
    ended: (viewer) => ended.push(viewer),
    log: (event, data) => logged.push([event, data]),
  });
  t.after(() => fallback.dispose());
  const never = new Promise(() => {});
  const guest = {
    isDestroyed: () => false,
    executeJavaScript: (script) =>
      script.includes('requestAnimationFrame') ? (page.frames ?? never) : (page.answers ?? Promise.resolve('visible')),
    capturePage: () => page.picture ?? never,
  };
  const pass = async (ms) => {
    for (let gone = 0; gone < ms; gone += 250) {
      t.mock.timers.tick(250);
      for (let turn = 0; turn < 10; turn++) await Promise.resolve();
    }
  };
  return { app, ended, fallback, guest, logged, pass };
}

test('a GPU process that dies ends native pages for good, and one line says that pictures came', async (t) => {
  let tries = 0;
  const { app, ended, fallback, logged, pass } = scene(t, {
    picture: async () => {
      tries += 1;
      if (tries < 4) throw new Error('UnknownVizError');
      return { image: {} };
    },
  });
  app.emit('child-process-gone', {}, { type: 'Utility', reason: 'crashed' });
  app.emit('child-process-gone', {}, { type: 'GPU', reason: 'clean-exit' });
  assert.equal(fallback.off(), false);
  app.emit('child-process-gone', {}, { type: 'GPU', reason: 'crashed' });
  assert.equal(fallback.off(), true);
  assert.deepEqual(ended, ['s']);
  assert.deepEqual(logged, [], 'not before there is a picture');
  await pass(1000);
  app.emit('child-process-gone', {}, { type: 'GPU', reason: 'crashed' });
  await pass(1000);
  assert.deepEqual(logged, [['browser-native-view-off', { reason: 'gpu-process-crashed', pages: 1, pictured: 1 }]]);
});

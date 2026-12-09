import assert from 'node:assert/strict';
import test from 'node:test';
import { scheduleFontWarmup } from './font-warmup';
import { installTestDom } from './test-support/test-dom.mjs';

const DESKTOP = { navigator: { userAgent: 'Electron/43.0.0' } };

function fontSet(document, faces) {
  const loaded = [];
  const listeners = new Map();
  const set = faces.map(({ family, unicodeRange }) => ({
    family,
    unicodeRange,
    status: 'unloaded',
    async load() {
      loaded.push(unicodeRange ? `${family} ${unicodeRange}` : family);
    },
  }));
  const of = (type) => {
    if (!listeners.has(type)) listeners.set(type, new Set());
    return listeners.get(type);
  };
  set.addEventListener = (type, listener) => of(type).add(listener);
  set.removeEventListener = (type, listener) => of(type).delete(listener);
  Object.defineProperty(document, 'fonts', { value: set });
  const dispatch = (type, fontfaces) => {
    for (const listener of [...of(type)]) listener({ type, fontfaces });
  };
  // Chromium's `loading` carries no faces; `loadingdone` lists the ones loaded.
  const browserLoads = (face) => {
    face.status = 'loading';
    dispatch('loading', []);
    face.status = 'loaded';
    dispatch('loadingdone', [face]);
  };
  const listening = () => [...listeners.values()].reduce((count, set) => count + set.size, 0);
  return { set, loaded, browserLoads, listening };
}

function idleQueue(window) {
  const pending = [];
  window.requestIdleCallback = (callback) => pending.push(callback);
  return () => {
    while (pending.length > 0) pending.shift()();
  };
}

test('desktop warmup primes UI glyphs and leaves equation fonts for rendered math', (t) => {
  const { window, document } = installTestDom(t, {
    html: '<!doctype html><html><body><div id="root">세션 4개</div></body></html>',
    globals: DESKTOP,
  });
  const { loaded } = fontSet(
    document,
    ['Pretendard Variable', 'KaTeX_Main', 'JetBrains Mono Variable', 'KaTeX_Size1'].map((family) => ({ family }))
  );
  const runIdle = idleQueue(window);
  scheduleFontWarmup();
  runIdle();
  assert.deepEqual(loaded, ['Pretendard Variable', 'JetBrains Mono Variable']);
});

test('desktop warmup loads no Hangul slices until Korean text is shown, then the rest of them', (t) => {
  const { window, document } = installTestDom(t, {
    html: '<!doctype html><html><body><div id="root">Sessions</div></body></html>',
    globals: DESKTOP,
  });
  const { set, loaded, browserLoads, listening } = fontSet(document, [
    { family: 'Pretendard Variable', unicodeRange: 'U+0-ff' },
    { family: 'Pretendard Variable', unicodeRange: 'U+ac00-ac0f' },
    { family: 'Pretendard Variable', unicodeRange: 'U+ac10-ac1f, U+ff01' },
    { family: 'JetBrains Mono Variable', unicodeRange: 'U+0-ff' },
  ]);
  const runIdle = idleQueue(window);
  scheduleFontWarmup();
  runIdle();
  assert.deepEqual(loaded, ['JetBrains Mono Variable U+0-ff']);

  // A Latin-only slice the page needs is no sign of Korean text.
  browserLoads(set[0]);
  runIdle();
  assert.deepEqual(loaded, ['JetBrains Mono Variable U+0-ff']);

  // The browser fetching a Hangul slice for text it renders warms the others.
  browserLoads(set[1]);
  runIdle();
  assert.deepEqual(loaded, ['JetBrains Mono Variable U+0-ff', 'Pretendard Variable U+ac10-ac1f, U+ff01']);
  assert.equal(listening(), 0);
});

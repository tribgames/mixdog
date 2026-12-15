import assert from 'node:assert/strict';
import test from 'node:test';
import { scheduleFontWarmup } from './font-warmup';
import { UI_LANGUAGE_STORAGE_KEY } from './i18n';
import { installTestDom } from './test-support/test-dom.mjs';

const DESKTOP = { navigator: { userAgent: 'Electron/43.0.0' } };
const BASE_LOADS = ['400 13px "JetBrains Mono Variable"', '16px "codicon"', '16px "seti"'];
const KOREAN_LOADS = [
  '400 15px "Pretendard Variable" 가한글새잘ㄱㄲㄴㄷㄸㄹㅁㅂㅃㅅㅆㅇㅈㅉㅊㅋㅌㅍㅎ',
  '400 15px "Pretendard Variable" ㅏㅐㅑㅒㅓㅔㅕㅖㅗㅘㅙㅚㅛㅜㅝㅞㅟㅠㅡㅢㅣ',
];

function fontSet(document, faces = []) {
  const loaded = [];
  const requested = [];
  const listeners = new Map();
  const set = faces.map(({ family, unicodeRange }) => ({
    family,
    unicodeRange,
    status: 'unloaded',
    async load() {
      loaded.push(unicodeRange ? `${family} ${unicodeRange}` : family);
    },
  }));
  set.load = async (font, text) => {
    requested.push(text === undefined ? font : `${font} ${text}`);
    return [];
  };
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
  return { set, loaded, requested, browserLoads, listening };
}

function idleQueue(window) {
  const pending = [];
  window.requestIdleCallback = (callback) => pending.push(callback);
  return async () => {
    while (pending.length > 0) {
      pending.shift()();
      await new Promise((resolve) => setImmediate(resolve));
    }
  };
}

test('desktop warmup primes mono, icons, and Korean input glyphs via FontFaceSet.load', async (t) => {
  const { window, document } = installTestDom(t, {
    html: '<!doctype html><html><body><div id="root">세션 4개</div></body></html>',
    globals: DESKTOP,
  });
  window.localStorage.setItem(UI_LANGUAGE_STORAGE_KEY, 'ko');
  const { loaded, requested, listening } = fontSet(
    document,
    ['Pretendard Variable', 'KaTeX_Main', 'JetBrains Mono Variable', 'KaTeX_Size1'].map((family) => ({ family }))
  );
  const runIdle = idleQueue(window);
  scheduleFontWarmup();
  await runIdle();
  assert.deepEqual(loaded, []);
  assert.deepEqual(requested, [...BASE_LOADS, ...KOREAN_LOADS]);
  assert.equal(listening(), 0);
});

test('desktop warmup skips Hangul until a Hangul slice loads, then warms Korean input glyphs', async (t) => {
  const { window, document } = installTestDom(t, {
    html: '<!doctype html><html><body><div id="root">Sessions</div></body></html>',
    globals: DESKTOP,
  });
  window.localStorage.setItem(UI_LANGUAGE_STORAGE_KEY, 'en');
  const { set, loaded, requested, browserLoads, listening } = fontSet(document, [
    { family: 'Pretendard Variable', unicodeRange: 'U+0-ff' },
    { family: 'Pretendard Variable', unicodeRange: 'U+ac00-ac0f' },
    { family: 'Pretendard Variable', unicodeRange: 'U+ac10-ac1f, U+ff01' },
    { family: 'JetBrains Mono Variable', unicodeRange: 'U+0-ff' },
  ]);
  const runIdle = idleQueue(window);
  scheduleFontWarmup();
  await runIdle();
  assert.deepEqual(loaded, []);
  assert.deepEqual(requested, BASE_LOADS);
  assert.equal(listening(), 1);

  // A Latin-only slice the page needs is no sign of Korean text.
  browserLoads(set[0]);
  await runIdle();
  assert.deepEqual(requested, BASE_LOADS);

  // A Hangul slice loading warms only the Korean input glyphs, leaving rare slices demand-driven.
  browserLoads(set[1]);
  await runIdle();
  assert.deepEqual(loaded, []);
  assert.deepEqual(requested, [...BASE_LOADS, ...KOREAN_LOADS]);
  assert.equal(listening(), 0);
});

test('desktop English UI with visible Korean text warms Korean input glyphs immediately', async (t) => {
  const { window, document } = installTestDom(t, {
    html: '<!doctype html><html><body><div id="root">세션 4개</div></body></html>',
    globals: DESKTOP,
  });
  window.localStorage.setItem(UI_LANGUAGE_STORAGE_KEY, 'en');
  const { loaded, requested, listening } = fontSet(document, [
    { family: 'Pretendard Variable', unicodeRange: 'U+ac00-ac0f' },
    { family: 'JetBrains Mono Variable', unicodeRange: 'U+0-ff' },
  ]);
  const runIdle = idleQueue(window);
  scheduleFontWarmup();
  await runIdle();
  assert.deepEqual(loaded, []);
  assert.deepEqual(requested, [...BASE_LOADS, ...KOREAN_LOADS]);
  assert.equal(listening(), 0);
});

test('remote warmup keeps the existing delayed face-set policy and skips KaTeX', async (t) => {
  const { window, document } = installTestDom(t, {
    html: '<!doctype html><html><body><div id="root">Sessions</div></body></html>',
    globals: { navigator: { userAgent: 'Mozilla/5.0 Chrome/131 Mobile', connection: { effectiveType: '4g' } } },
  });
  window.mixdogRemoteServer = 'https://relay.mixdog.test';
  window.localStorage.setItem(UI_LANGUAGE_STORAGE_KEY, 'ko');
  const timers = [];
  window.setTimeout = (callback, delay) => timers.push({ callback, delay });
  const { loaded, requested, listening } = fontSet(
    document,
    ['Pretendard Variable', 'KaTeX_Main', 'JetBrains Mono Variable'].map((family) => ({ family }))
  );
  const runIdle = idleQueue(window);
  scheduleFontWarmup();
  assert.equal(timers.length, 1);
  assert.equal(timers[0].delay, 3_000);
  assert.deepEqual(loaded, []);
  assert.equal(listening(), 0);

  timers[0].callback();
  await runIdle();
  assert.deepEqual(loaded, ['Pretendard Variable', 'JetBrains Mono Variable']);
  assert.deepEqual(requested, []);
});

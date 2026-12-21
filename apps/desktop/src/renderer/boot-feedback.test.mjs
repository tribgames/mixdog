import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { runInNewContext } from 'node:vm';
import { JSDOM } from 'jsdom';
import { buildSync } from 'esbuild';
import { fileURLToPath } from 'node:url';
import { SUPPORTED_UI_LANGUAGES, UI_LANGUAGE_STORAGE_KEY } from '../shared/ui-language';
import { generatedCatalogs } from '../../scripts/i18n/native-catalogs.mjs';
import { appMetaElement, stampAppMeta } from '../../scripts/app-meta.mjs';

const source = readFileSync(new URL('./public/boot.js', import.meta.url), 'utf8');
const PAGE = '<!doctype html><html><body><div id="root"></div></body></html>';

/** The page as the build ships it: the renderer build's own stamp fills in the version and changelogs. */
function stampedPage() {
  const dir = mkdtempSync(join(tmpdir(), 'mixdog-boot-page-'));
  try {
    writeFileSync(join(dir, 'index.html'), PAGE.replace('<body>', `<head>${appMetaElement({})}</head><body>`));
    stampAppMeta(dir);
    return readFileSync(join(dir, 'index.html'), 'utf8');
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

test('inlined recovery catalogs cannot break out of their script element', async () => {
  const payload = '</script><script>window.translationInjected = true</script>';
  const state = {
    catalogs: new Map([['en', { Recovery: payload }]]),
    nativeKeys: [],
    bootKeys: ['Recovery'],
  };
  const boot = [...generatedCatalogs(state)].find(([url]) => url.pathname.endsWith('/boot.js'))[1];
  const dom = new JSDOM(
    `<!doctype html><html><head><script>${boot}</script></head><body><div id="root"><main></main></div></body></html>`,
    {
      url: 'https://mixdog.test',
      runScripts: 'dangerously',
    }
  );
  try {
    assert.equal(dom.window.translationInjected, undefined);
    assert.equal(dom.window.bootT('Recovery'), payload);
    // Let boot observe the mounted root and disconnect before closing its window.
    await Promise.resolve();
  } finally {
    dom.window.close();
  }
});

function harness(installed = false, { language, systemLanguages, url = 'https://mixdog.test/', page = PAGE } = {}) {
  const dom = new JSDOM(page, {
    runScripts: 'outside-only',
    url,
  });
  const timers = [];
  const observers = [];
  const NativeMutationObserver = dom.window.MutationObserver;
  dom.window.MutationObserver = class extends NativeMutationObserver {
    constructor(callback) {
      super(callback);
      observers.push(this);
    }
  };
  const close = dom.window.close.bind(dom.window);
  dom.window.close = () => {
    for (const observer of observers) observer.disconnect();
    close();
  };
  if (installed) {
    Object.defineProperty(dom.window.navigator, 'userAgent', { value: 'iPhone' });
    Object.defineProperty(dom.window.navigator, 'standalone', { value: true });
  }
  if (language) dom.window.localStorage.setItem(UI_LANGUAGE_STORAGE_KEY, language);
  if (systemLanguages) {
    Object.defineProperty(dom.window.navigator, 'languages', { value: systemLanguages });
    Object.defineProperty(dom.window.navigator, 'language', { value: systemLanguages[0] });
  }
  dom.window.setTimeout = (callback, delay) => {
    timers.push({ callback, delay });
    return timers.length;
  };
  dom.window.eval(source);
  return {
    dom,
    document: dom.window.document,
    pending: (delay) => timers.filter((timer) => timer.delay === delay).length,
    run(delay) {
      const pending = timers.filter((timer) => timer.delay === delay);
      for (const timer of pending) {
        timers.splice(timers.indexOf(timer), 1);
        timer.callback();
      }
    },
  };
}

test('startup waits thirty seconds before offering retry and a later mount clears the dialog', async () => {
  const h = harness();
  try {
    h.run(7000);
    h.run(8000);
    assert.equal(h.document.querySelector('[role="alertdialog"]'), null);
    h.run(30000);
    const dialog = h.document.querySelector('[role="alertdialog"]');
    assert.match(dialog.textContent, /30 seconds/);
    assert.equal(dialog.querySelector('button').textContent, 'Try again');
    assert.equal(dialog.querySelector('details').hidden, true);
    h.document.getElementById('root').append(h.document.createElement('main'));
    await Promise.resolve();
    assert.equal(h.document.querySelector('[role="alertdialog"]'), null);
  } finally {
    h.dom.window.close();
  }
});

test('startup errors wait for the deadline, remain in collapsed details, and clear on recovery', async () => {
  const h = harness();
  try {
    h.dom.window.dispatchEvent(
      new h.dom.window.ErrorEvent('error', {
        message: 'Failed to fetch dynamically imported module',
      })
    );
    h.run(400);
    assert.equal(h.document.querySelector('[role="alertdialog"]'), null);
    h.run(30000);
    const details = h.document.querySelector('details');
    assert.equal(details.hidden, false);
    assert.equal(details.open, false);
    assert.match(details.textContent, /Failed to fetch dynamically imported module/);
    h.document.getElementById('root').append(h.document.createElement('main'));
    await Promise.resolve();
    assert.equal(h.document.querySelector('[role="alertdialog"]'), null);
  } finally {
    h.dom.window.close();
  }
});

test('late pairing UI replaces the timeout dialog without being covered again', async () => {
  const h = harness();
  try {
    h.run(30000);
    const pairing = h.document.createElement('section');
    pairing.id = 'mixdog-remote-pairing';
    h.document.body.append(pairing);
    await Promise.resolve();
    assert.equal(h.document.querySelector('[role="alertdialog"]'), null);
    h.dom.window.dispatchEvent(new h.dom.window.ErrorEvent('error', { message: 'offline' }));
    h.run(400);
    assert.equal(h.document.querySelector('[role="alertdialog"]'), null);
    assert.equal(pairing.isConnected, true);
  } finally {
    h.dom.window.close();
  }
});

test('startup completing before the deadline never shows the timeout dialog', async () => {
  const h = harness();
  try {
    h.document.getElementById('root').append(h.document.createElement('main'));
    await Promise.resolve();
    h.run(30000);
    assert.equal(h.document.querySelector('[role="alertdialog"]'), null);
  } finally {
    h.dom.window.close();
  }
});

test('errors raised after the app has started are not collected for the start-up dialog', async () => {
  const h = harness();
  try {
    h.document.getElementById('root').append(h.document.createElement('main'));
    await Promise.resolve();
    for (let index = 0; index < 3; index += 1) {
      h.dom.window.dispatchEvent(
        new h.dom.window.ErrorEvent('error', {
          message: 'ResizeObserver loop completed with undelivered notifications',
        })
      );
    }
    assert.equal(h.pending(400), 0, 'no start-up dialog is scheduled for a running app');
  } finally {
    h.dom.window.close();
  }
});

test('a file that fails to load reloads the page only when that takes no unsent input with it', async () => {
  const h = harness();
  try {
    h.document.getElementById('root').append(h.document.createElement('main'));
    await Promise.resolve();
    let recoveries = 0;
    h.dom.window.caches = {
      delete: () => {
        recoveries += 1;
        return new Promise(() => undefined);
      },
    };
    let unsent = true;
    h.dom.window.mixdogHasUnsentInput = () => unsent;
    const link = h.document.createElement('link');
    link.href = 'https://mixdog.test/assets/gone.js';
    h.document.head.append(link);
    const fail = () => link.dispatchEvent(new h.dom.window.Event('error'));
    fail();
    assert.equal(recoveries, 0);
    assert.equal(h.pending(400), 0, 'nor does the start-up dialog cover it');
    unsent = false;
    fail();
    assert.equal(recoveries, 1, 'the next failure recovers as before');
  } finally {
    h.dom.window.close();
  }
});

test('installed iOS keeps the first-paint gate until the thirty-second fallback', () => {
  const h = harness(true);
  try {
    h.run(8000);
    assert.equal(h.document.documentElement.hasAttribute('data-mixdog-booting'), true);
    assert.equal(h.document.querySelector('[role="alertdialog"]'), null);
    h.run(30000);
    assert.equal(h.document.documentElement.hasAttribute('data-mixdog-booting'), false);
    assert.ok(h.document.querySelector('[role="alertdialog"]'));
  } finally {
    h.dom.window.close();
  }
});

test('retry requests a page reload and Korean users receive a Korean dialog', () => {
  const dom = new JSDOM('<!doctype html><html><body><div id="root"></div></body></html>');
  try {
    const timers = [];
    let reloads = 0;
    runInNewContext(source, {
      window: {
        addEventListener() {},
        location: {
          reload() {
            reloads += 1;
          },
        },
      },
      document: dom.window.document,
      navigator: { userAgent: 'test', language: 'ko-KR' },
      MutationObserver: dom.window.MutationObserver,
      setTimeout(callback, delay) {
        timers.push({ callback, delay });
      },
    });
    timers.find((timer) => timer.delay === 30000).callback();
    const dialog = dom.window.document.querySelector('[role="alertdialog"]');
    assert.match(dialog.textContent, /연결 시간이 평소보다 오래 걸리고 있습니다/);
    const retry = dialog.querySelector('button');
    assert.equal(retry.textContent, '다시 시도');
    retry.click();
    assert.equal(reloads, 1);
  } finally {
    dom.window.close();
  }
});

test('recovery works in every selected language before application modules load', () => {
  for (const { value: language } of SUPPORTED_UI_LANGUAGES) {
    const catalog =
      language === 'en' ? {} : JSON.parse(readFileSync(new URL(`./locales/${language}.json`, import.meta.url)));
    const h = harness(false, { language, systemLanguages: ['ko-KR'] });
    try {
      h.run(30000);
      const title = 'Connection is taking longer than expected';
      assert.equal(h.document.documentElement.lang, language);
      assert.equal(h.document.querySelector('h2').textContent, catalog[title] || title, language);
      assert.equal(h.document.querySelector('button').textContent, catalog['Try again'] || 'Try again', language);
    } finally {
      h.dom.window.close();
    }
  }
});

test('boot ignores invalid saved preferences and honors explicit Chinese scripts', () => {
  for (const [systemLanguages, language] of [
    [['xx-ZZ', 'ja-JP'], 'ja'],
    [['zh-Hans-HK'], 'zh-CN'],
    [['zh-Hant-CN'], 'zh-TW'],
  ]) {
    const h = harness(false, { language: 'invalid', systemLanguages });
    try {
      assert.equal(h.document.documentElement.lang, language);
    } finally {
      h.dom.window.close();
    }
  }
});

test('the real pre-React pairing screen uses early catalogs and treats translations as text', async () => {
  const remoteSource = buildSync({
    entryPoints: [fileURLToPath(new URL('./remote-shim.ts', import.meta.url))],
    bundle: true,
    // remote-shim-adapters.ts reads the group adapters with import.meta.glob (a bundler feature); none here.
    define: { 'import.meta.glob': 'noGlob' },
    banner: { js: 'const noGlob = () => ({});' },
    platform: 'browser',
    format: 'iife',
    write: false,
    logLevel: 'silent',
  }).outputFiles[0].text;
  const page = stampedPage();
  for (const { value: language } of SUPPORTED_UI_LANGUAGES) {
    const catalog =
      language === 'en' ? {} : JSON.parse(readFileSync(new URL(`./locales/${language}.json`, import.meta.url)));
    const h = harness(false, { language, url: 'https://mixdog.test/d/abcdef0123456789/', page });
    try {
      h.dom.window.TextEncoder = TextEncoder;
      h.dom.window.TextDecoder = TextDecoder;
      Object.defineProperty(h.dom.window, 'crypto', { value: globalThis.crypto });
      h.dom.window.fetch = () => new Promise(() => undefined);
      h.dom.window.eval(remoteSource);
      await new Promise((resolve) => setTimeout(resolve, 25));
      const heading = h.document.querySelector('.mxp-title');
      const key = 'Allow it on your PC';
      assert.equal(heading?.textContent, catalog[key] || key, language);
      assert.equal(h.document.querySelector('.mxp-step'), null, language);
    } finally {
      h.dom.window.close();
    }
  }
  const h = harness(false, { url: 'https://mixdog.test/d/abcdef0123456789/', page });
  try {
    h.dom.window.bootT = () => '<img src=x onerror="throw 1">';
    Object.defineProperty(h.dom.window, 'crypto', { value: globalThis.crypto });
    h.dom.window.fetch = () => new Promise(() => undefined);
    h.dom.window.eval(remoteSource);
    await new Promise((resolve) => setTimeout(resolve, 25));
    assert.equal(h.document.querySelector('.mxp-title').textContent, '<img src=x onerror="throw 1">');
    assert.equal(h.document.querySelector('img[onerror]'), null);
  } finally {
    h.dom.window.close();
  }
});

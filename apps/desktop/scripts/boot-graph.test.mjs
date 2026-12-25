import assert from 'node:assert/strict';
import { existsSync, readFileSync, statSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, extname, relative, resolve } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { transformSync } from 'esbuild';
import { JSDOM } from 'jsdom';
import { build } from '../src/renderer/test-support/cached-build.mjs';

const app = fileURLToPath(new URL('..', import.meta.url));
const bootScriptSource = readFileSync(resolve(app, 'src/renderer/public/boot.js'), 'utf8');
const source = (path) => resolve(app, path);
const CODE = ['.ts', '.tsx', '.mts', '.js', '.mjs'];
// After esbuild strips the types, every remaining static import or re-export names its module in one of these.
const STATIC_IMPORT = /(?:^|[;\n])\s*(?:import|export)\b(?:[^'"();]*?\bfrom\s*)?\s*(['"])([^'"]+)\1/g;

function resolveModule(from, specifier) {
  if (!specifier.startsWith('.')) return null;
  const base = resolve(dirname(from), specifier.replace(/\?.*$/, ''));
  const candidates = [
    base,
    ...CODE.map((extension) => base + extension),
    ...CODE.map((extension) => resolve(base, `index${extension}`)),
  ];
  return candidates.find((path) => existsSync(path) && statSync(path).isFile()) ?? null;
}

/** The source modules the roots evaluate before anything they import dynamically: their static-import closure. */
function staticGraph(entries, minModules = 50) {
  const seen = new Set();
  const visit = (path) => {
    if (seen.has(path)) return;
    seen.add(path);
    const extension = extname(path);
    if (!CODE.includes(extension)) return;
    const loader = extension === '.tsx' ? 'tsx' : extension.endsWith('ts') ? 'ts' : 'js';
    const { code } = transformSync(readFileSync(path, 'utf8'), { loader, format: 'esm', jsx: 'preserve' });
    for (const [, , specifier] of code.matchAll(STATIC_IMPORT)) {
      const target = resolveModule(path, specifier);
      if (target) visit(target);
    }
  };
  for (const entry of entries) visit(source(entry));
  assert.ok(seen.size >= minModules, 'graph resolved');
  return [...seen].map((path) => relative(app, path).replaceAll('\\', '/'));
}

const absent = (graph, modules) => {
  for (const module of modules) {
    assert.ok(existsSync(source(module)), `${module} exists`);
    assert.equal(graph.includes(module), false, `${module} is in the boot graph`);
  }
};

test('the desktop renderer entry leaves phone push and remote transport code to first use', () => {
  const graph = staticGraph(
    // The desktop's boot: the entry, then the language and the shell it imports before the first paint.
    ['src/renderer/main.tsx', 'src/renderer/i18n.ts', 'src/renderer/bootstrap.tsx']
  );
  assert.ok(graph.includes('src/renderer/App.tsx'));
  absent(graph, [
    'src/renderer/push-notification-bridge.ts',
    'src/renderer/native-push-bridge.ts',
    'src/shared/remote-e2ee.ts',
    'src/shared/remote-transport.ts',
  ]);
});

test('building the direct API families imports neither the pairing window nor the terminal feed', () => {
  const graph = staticGraph(['src/renderer/core-direct/install.ts']);
  assert.ok(graph.includes('src/renderer/core-direct/api-settings.ts'));
  assert.ok(graph.includes('src/renderer/core-direct/api-terminal.ts'));
  absent(graph, ['src/main/remote-access-info.ts', 'src/renderer/core-direct/terminal-feed.ts']);
});

test('no part of the renderer reaches electron, what it loads on first use included', async () => {
  const { metafile } = await build({
    entryPoints: [source('src/renderer/main.tsx')],
    absWorkingDir: app,
    outdir: 'graph',
    bundle: true,
    write: false,
    metafile: true,
    packages: 'external',
    format: 'esm',
    logLevel: 'silent',
  });
  const modules = Object.entries(metafile.inputs);
  assert.ok(modules.length >= 1000, 'graph resolved');
  assert.deepEqual(
    modules.filter(([, { imports }]) => imports.some(({ path }) => path === 'electron')).map(([path]) => path),
    []
  );
});

test('the renderer entry stays minimal ahead of i18n, core-direct install and bootstrap', () => {
  const graph = staticGraph(['src/renderer/main.tsx'], 5);
  assert.ok(graph.includes('src/renderer/main.tsx'));
  assert.ok(graph.includes('src/renderer/shell-update-state.ts'));
  absent(graph, [
    'src/renderer/touch-gestures.ts',
    'src/renderer/remote-browser-touch.ts',
    'src/renderer/markdown-body-loader.ts',
    'src/renderer/markdown-worker-client.ts',
  ]);
});

test('the main process registers IPC without importing the handler families, post-boot services or every native catalog', () => {
  const graph = staticGraph(['src/main/index.ts']);
  assert.ok(graph.includes('src/main/ipc.ts'));
  absent(graph, [
    'src/main/ipc-file-dialogs.ts',
    'src/main/ipc-projects.ts',
    'src/main/ipc-project-files.ts',
    'src/main/ipc-browser.ts',
    'src/main/ipc-computer.ts',
    'src/main/ipc-visualize.ts',
    'src/main/ipc-source-control.ts',
    'src/main/server-file-access.ts',
    'src/main/server-upload-coordinator.ts',
    'src/shared/native-ui-catalogs.json',
    'src/main/session-runtime-end.ts',
    'src/main/secret-input.ts',
    'src/main/updater-controller.ts',
    'src/main/updater-feed.ts',
    'src/main/notification-sound.ts',
    'src/main/crash-handler-watch.ts',
  ]);
});

const LOCALES = ['de', 'es', 'fr', 'it', 'ja', 'ko', 'pt-BR', 'ru', 'vi', 'zh-CN', 'zh-TW'];

async function loadDesktopConfig() {
  const previous = globalThis.__dirname;
  globalThis.__dirname = app;
  try {
    return await import('../electron.vite.config.ts');
  } finally {
    if (previous === undefined) delete globalThis.__dirname;
    else globalThis.__dirname = previous;
  }
}

function makeFirstScreenBundle() {
  const chunk = (fileName, name, extra = {}) => [
    fileName,
    {
      type: 'chunk',
      fileName,
      name,
      isEntry: false,
      imports: [],
      moduleIds: [],
      code: '',
      viteMetadata: { importedCss: new Set() },
      ...extra,
    },
  ];
  const asset = (fileName, source = '') => [fileName, { type: 'asset', fileName, source }];
  const fontFacesCss = [
    '@font-face{font-family:JetBrains Mono Variable;src:url(./jetbrains-mono-latin-wght-normal-aaaa1111.woff2) format("woff2-variations")}',
    '@font-face{font-family:JetBrains Mono Variable;src:url(./jetbrains-mono-cyrillic-wght-normal-bbbb2222.woff2) format("woff2-variations")}',
    '@font-face{font-family:Pretendard Variable;src:url(./PretendardVariable.subset.12-cccc3333.woff2) format("woff2-variations")}',
    '@font-face{font-family:Pretendard Variable;src:url(./PretendardVariable.subset.89-dddd4444.woff2) format("woff2-variations")}',
    '@font-face{font-family:Pretendard Variable;src:url(./PretendardVariable.subset.90-eeee5555.woff2) format("woff2-variations")}',
    '@font-face{font-family:Pretendard Variable;src:url(./PretendardVariable.subset.91-ffff6666.woff2) format("woff2-variations")}',
    '@font-face{font-family:KaTeX_Main;src:url(./KaTeX_Main-Regular-1111aaaa.woff2) format("woff2")}',
    '@font-face{font-family:codicon;font-display:block;src:url(./codicon-2222bbbb.ttf?9aab6318a6710999273bab9c78a9fd71) format("truetype")}',
    '@font-face{font-family:seti;src:url(./seti-3333cccc.woff) format("woff")}',
  ].join('');
  return Object.fromEntries([
    // Listed ahead of index.html on purpose to verify non-app entries are never picked as the main entry.
    chunk('assets/remote-transport-peer-1111.js', 'remote-transport-peer', {
      isEntry: true,
      facadeModuleId: source('src/renderer/remote-transport-peer.html'),
      imports: ['assets/remote-transport-2222.js'],
    }),
    chunk('assets/remote-transport-2222.js', 'remote-transport'),
    chunk('assets/desktop-pet-3333.js', 'desktop-pet', {
      isEntry: true,
      facadeModuleId: source('src/renderer/desktop-pet.html'),
    }),
    chunk('assets/remote-webrtc-sender-4444.js', 'remote-webrtc-sender', {
      isEntry: true,
      facadeModuleId: source('src/renderer/remote-webrtc-sender.html'),
    }),
    chunk('assets/index-main.js', 'index', {
      isEntry: true,
      facadeModuleId: source('src/renderer/index.html'),
      imports: ['assets/entry-static.js'],
    }),
    chunk('assets/entry-static.js', 'entry-static'),
    chunk('assets/remote-shim-web.js', 'remote-shim', {
      facadeModuleId: source('src/renderer/remote-shim.ts'),
      imports: ['assets/remote-only.js', 'assets/i18n-core.js'],
    }),
    chunk('assets/remote-only.js', 'remote-only'),
    chunk('assets/mobile-surface-web.js', 'mobile-surface', {
      facadeModuleId: source('src/renderer/mobile-surface.ts'),
    }),
    chunk('assets/i18n-core.js', 'i18n', {
      facadeModuleId: source('src/renderer/i18n.ts'),
      imports: ['assets/entry-static.js', 'assets/ui-vendor-core.js'],
    }),
    chunk('assets/ui-vendor-core.js', 'ui-vendor'),
    chunk('assets/install-core.js', 'install', {
      facadeModuleId: source('src/renderer/core-direct/install.ts'),
      imports: ['assets/install-dep.js', 'assets/i18n-core.js'],
    }),
    chunk('assets/install-dep.js', 'install-dep'),
    chunk('assets/boot-session-read-core.js', 'boot-session-read', {
      facadeModuleId: source('src/renderer/boot-session-read.ts'),
      imports: ['assets/session-read-dep.js', 'assets/i18n-core.js'],
    }),
    chunk('assets/session-read-dep.js', 'session-read-dep'),
    chunk('assets/bootstrap-core.js', 'bootstrap', {
      facadeModuleId: source('src/renderer/bootstrap.tsx'),
      imports: ['assets/react-vendor-core.js', 'assets/ui-vendor-core.js', 'assets/MarkdownBody-core.js'],
      viteMetadata: {
        importedCss: new Set([
          'assets/bootstrap-aaaa.css',
          'assets/font-faces-bbbb.css',
          'assets/bootstrap-styles-cccc.css',
        ]),
      },
    }),
    chunk('assets/react-vendor-core.js', 'react-vendor'),
    chunk('assets/MarkdownBody-core.js', 'MarkdownBody', {
      facadeModuleId: source('src/renderer/MarkdownBody.tsx'),
      viteMetadata: { importedCss: new Set(['assets/MarkdownBody-dddd.css']) },
    }),
    ...LOCALES.map((language) =>
      chunk(`assets/${language}-locale.js`, language, {
        facadeModuleId: source(`src/renderer/locales/${language}.json`),
      })
    ),
    asset('assets/bootstrap-aaaa.css', '.app{}'),
    asset('assets/font-faces-bbbb.css', fontFacesCss),
    asset('assets/bootstrap-styles-cccc.css', ':root{}'),
    asset('assets/MarkdownBody-dddd.css', '.md{}'),
    asset('assets/jetbrains-mono-latin-wght-normal-aaaa1111.woff2', 'woff2'),
    asset('assets/jetbrains-mono-cyrillic-wght-normal-bbbb2222.woff2', 'woff2'),
    asset('assets/PretendardVariable.subset.12-cccc3333.woff2', 'woff2'),
    asset('assets/PretendardVariable.subset.89-dddd4444.woff2', 'woff2'),
    asset('assets/PretendardVariable.subset.90-eeee5555.woff2', 'woff2'),
    asset('assets/PretendardVariable.subset.91-ffff6666.woff2', 'woff2'),
    asset('assets/KaTeX_Main-Regular-1111aaaa.woff2', 'woff2'),
    asset('assets/codicon-2222bbbb.ttf', 'ttf'),
    // A second codicon binary from another package (e.g. Monaco) not referenced by font-faces.css.
    asset('assets/codicon-monaco.ttf', 'ttf'),
    asset('assets/seti-3333cccc.woff', 'woff'),
  ]);
}

function makeMemoryStorage(initial = {}) {
  const map = new Map(Object.entries(initial));
  return {
    get length() {
      return map.size;
    },
    key(index) {
      return [...map.keys()][index] ?? null;
    },
    getItem(key) {
      return map.has(key) ? map.get(key) : null;
    },
    setItem(key, value) {
      map.set(key, String(value));
    },
    removeItem(key) {
      map.delete(key);
    },
    clear() {
      map.clear();
    },
  };
}

function evalBootDom(html, { url, userAgent, languages = ['en-US'], standalone = false, storage = {} }) {
  const dom = new JSDOM(html, { runScripts: 'outside-only', url });
  const observers = [];
  const NativeObserver = dom.window.MutationObserver;
  dom.window.MutationObserver = class extends NativeObserver {
    constructor(callback) {
      super(callback);
      observers.push(this);
    }
  };
  Object.defineProperty(dom.window.navigator, 'userAgent', { configurable: true, value: userAgent });
  Object.defineProperty(dom.window.navigator, 'languages', { configurable: true, value: languages });
  Object.defineProperty(dom.window.navigator, 'language', { configurable: true, value: languages[0] ?? 'en' });
  dom.window.matchMedia = (query) => ({
    matches: standalone && query === '(display-mode: standalone)',
    media: query,
    addEventListener() {},
    removeEventListener() {},
  });
  if (url.startsWith('file:')) {
    Object.defineProperty(dom.window, 'localStorage', { configurable: true, value: makeMemoryStorage(storage) });
  } else {
    for (const [key, value] of Object.entries(storage)) dom.window.localStorage.setItem(key, value);
  }
  dom.window.setTimeout = () => 0;
  try {
    dom.window.eval(bootScriptSource);
    const links = [...dom.window.document.head.children]
      .filter((node) => node.tagName === 'LINK')
      .map((link) => ({
        rel: link.rel,
        as: link.getAttribute('as'),
        type: link.getAttribute('type'),
        crossorigin: link.hasAttribute('crossorigin'),
        fetchpriority: link.getAttribute('fetchpriority'),
        href: link.getAttribute('href'),
        surface: link.getAttribute('data-mixdog-surface'),
        locale: link.getAttribute('data-mixdog-locale'),
      }));
    return {
      links,
      booting: dom.window.document.documentElement.hasAttribute('data-mixdog-booting'),
      lang: dom.window.document.documentElement.lang,
    };
  } finally {
    dom.window.mixdogRevealApp?.();
    for (const observer of observers) observer.disconnect();
    dom.window.close();
  }
}

test('the renderer keeps typed text visible while another Hangul subset loads', async () => {
  const { default: config } = await loadDesktopConfig();
  const fonts = config.renderer.plugins.find((plugin) => plugin?.name === 'mixdog-local-font-display-fallback');
  const path = createRequire(import.meta.url).resolve(
    'pretendard/dist/web/variable/pretendardvariable-dynamic-subset.css'
  );
  const original = readFileSync(path, 'utf8');
  const css = fonts.transform(original, path)?.code ?? original;
  const displays = new Set(Array.from(css.matchAll(/font-display:\s*(\w+)/g), (match) => match[1]));
  assert.deepEqual(displays, new Set(['swap']));
});

test('first-screen hints emit overlapping desktop bootstrap, locale, style and critical font preloads without altering phone hints', async () => {
  const { injectFirstScreenHints } = await loadDesktopConfig();
  const warnings = [];
  const inputHtml = `<!doctype html><html><head>
    <meta name="viewport" content="width=device-width">
    <link rel="preload" href="./assets/seti-3333cccc.woff" as="font" type="font/woff" crossorigin data-mixdog-surface="desktop" />
    <!--mixdog-first-screen-->
  </head><body><div id="root"></div></body></html>`;
  const stampedHtml = injectFirstScreenHints(inputHtml, makeFirstScreenBundle(), {
    desktopDir: app,
    warn: (message) => warnings.push(message),
  });
  assert.deepEqual(warnings, [], 'every expected desktop and web first-screen asset matched');

  // 1. Electron desktop with explicit stored Korean (overriding system Japanese):
  const desktopKo = evalBootDom(stampedHtml, {
    url: 'file:///app/out/renderer/index.html',
    userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/144 Electron/43.0.0',
    languages: ['ja-JP', 'ja'],
    storage: { 'mixdog.desktop.ui-language.v1': 'ko' },
  });
  assert.equal(desktopKo.lang, 'ko');
  assert.equal(desktopKo.booting, false, 'Electron keeps its native hidden-window / boot-cover gate');
  assert.equal(
    desktopKo.links.some((link) => link.rel === 'stylesheet'),
    false,
    'desktop preloads stylesheets as style instead of changing Vite cascade order'
  );
  const desktopStyles = desktopKo.links.filter((link) => link.rel === 'preload' && link.as === 'style');
  assert.deepEqual(
    desktopStyles.map((link) => new URL(link.href).pathname.split('/').pop()),
    ['font-faces-bbbb.css', 'bootstrap-aaaa.css', 'bootstrap-styles-cccc.css', 'MarkdownBody-dddd.css']
  );
  assert.ok(desktopStyles.every((link) => link.crossorigin && link.fetchpriority === 'high'));

  const desktopModules = desktopKo.links.filter((link) => link.rel === 'modulepreload');
  const desktopModuleFiles = desktopModules.map((link) => new URL(link.href).pathname.split('/').pop());
  assert.deepEqual(desktopModuleFiles, [
    'ko-locale.js',
    'i18n-core.js',
    'ui-vendor-core.js',
    'install-core.js',
    'install-dep.js',
    'boot-session-read-core.js',
    'session-read-dep.js',
    'bootstrap-core.js',
    'react-vendor-core.js',
    'MarkdownBody-core.js',
  ]);
  assert.ok(
    desktopModules.every((link) => link.href.startsWith('file:///app/out/renderer/assets/') && link.crossorigin)
  );
  for (const high of [
    'ko-locale.js',
    'i18n-core.js',
    'install-core.js',
    'boot-session-read-core.js',
    'bootstrap-core.js',
    'react-vendor-core.js',
    'ui-vendor-core.js',
  ]) {
    const match = desktopModules.find((link) => link.href.endsWith(`/${high}`));
    assert.equal(match?.fetchpriority, 'high', `${high} has high fetchpriority`);
  }
  assert.equal(desktopModuleFiles.includes('remote-shim-web.js'), false, 'desktop skips remote-shim');
  assert.equal(desktopModuleFiles.includes('remote-transport-peer-1111.js'), false, 'desktop skips peer host entry');
  assert.equal(
    desktopModuleFiles.includes('entry-static.js'),
    false,
    'desktop skips entry static imports already in head'
  );
  assert.equal(desktopModuleFiles.includes('ja-locale.js'), false, 'desktop skips non-chosen locales');

  const desktopFonts = desktopKo.links.filter((link) => link.rel === 'preload' && link.as === 'font');
  assert.deepEqual(
    desktopFonts.map((link) => {
      const parsed = new URL(link.href);
      return `${parsed.pathname.split('/').pop()}${parsed.search}`;
    }),
    [
      'jetbrains-mono-latin-wght-normal-aaaa1111.woff2',
      'PretendardVariable.subset.89-dddd4444.woff2',
      'PretendardVariable.subset.90-eeee5555.woff2',
      'PretendardVariable.subset.91-ffff6666.woff2',
      'codicon-2222bbbb.ttf?9aab6318a6710999273bab9c78a9fd71',
      'seti-3333cccc.woff',
    ]
  );
  assert.ok(desktopFonts.every((link) => link.crossorigin));

  // 2. Electron English promotes zero locale chunks:
  const desktopEn = evalBootDom(stampedHtml, {
    url: 'file:///app/out/renderer/index.html',
    userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/144 Electron/43.0.0',
    languages: ['en-US'],
  });
  assert.equal(
    desktopEn.links.some((link) => link.locale !== null),
    false,
    'English Electron promotes no locale chunk'
  );

  // 3. Electron with a custom UI font skips Pretendard Latin/UI subset 91 while keeping unconditional launch faces:
  const desktopCustomUi = evalBootDom(stampedHtml, {
    url: 'file:///app/out/renderer/index.html',
    userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/144 Electron/43.0.0',
    languages: ['en-US'],
    storage: { 'mixdog.desktop.fonts.v1': JSON.stringify({ ui: 'Inter' }) },
  });
  const customFonts = desktopCustomUi.links
    .filter((link) => link.rel === 'preload' && link.as === 'font')
    .map((link) => new URL(link.href).pathname.split('/').pop());
  assert.equal(customFonts.includes('PretendardVariable.subset.91-ffff6666.woff2'), false);
  assert.deepEqual(customFonts, [
    'jetbrains-mono-latin-wght-normal-aaaa1111.woff2',
    'PretendardVariable.subset.89-dddd4444.woff2',
    'PretendardVariable.subset.90-eeee5555.woff2',
    'codicon-2222bbbb.ttf',
    'seti-3333cccc.woff',
  ]);

  // 4. Installed phone app keeps its remote-first stylesheets and modulepreloads, never promoting desktop-only assets:
  const phoneKo = evalBootDom(stampedHtml, {
    url: 'https://mixdog.test/d/device/',
    userAgent: 'Mozilla/5.0 (Linux; Android 15; Pixel 8) AppleWebKit/537.36 Chrome/131 Mobile',
    languages: ['ko-KR', 'ko'],
    standalone: true,
  });
  assert.equal(phoneKo.booting, true);
  assert.equal(
    phoneKo.links.some((link) => link.rel === 'preload'),
    false,
    'installed phone never promotes desktop preload hints'
  );
  const phoneModuleFiles = phoneKo.links
    .filter((link) => link.rel === 'modulepreload')
    .map((link) => new URL(link.href).pathname.split('/').pop());
  assert.ok(phoneModuleFiles.includes('index-main.js'), 'phone entry resolves to index.html, not peer host');
  assert.ok(phoneModuleFiles.includes('remote-shim-web.js'));
  assert.ok(phoneModuleFiles.includes('ko-locale.js'));
  assert.equal(phoneModuleFiles.includes('remote-transport-peer-1111.js'), false);
  assert.equal(phoneModuleFiles.includes('install-core.js'), false);
  assert.equal(phoneModuleFiles.includes('boot-session-read-core.js'), false);
  assert.equal(phoneModuleFiles.includes('ja-locale.js'), false);

  // 5. Plain browser tab promotes nothing:
  const plainTab = evalBootDom(stampedHtml, {
    url: 'https://mixdog.test/d/device/',
    userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/144',
    languages: ['ko-KR'],
    standalone: false,
  });
  assert.deepEqual(plainTab.links, []);
  assert.equal(plainTab.booting, false);
});

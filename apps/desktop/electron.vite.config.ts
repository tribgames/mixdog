// electron-vite configuration for the desktop app.
// Third-party derivation notices: NOTICE.md at the repository root.
import { existsSync, mkdirSync, readdirSync, readFileSync, realpathSync, renameSync, statSync, writeFileSync } from 'node:fs';
import { dirname, join, posix, resolve } from 'node:path';

import react from '@vitejs/plugin-react-swc';
import { defineConfig, externalizeDepsPlugin } from 'electron-vite';
import type { OutputAsset, OutputChunk } from 'rollup';
import { isFileLoadingAllowed, type Plugin, searchForWorkspaceRoot } from 'vite';
import { stampRendererShell } from './scripts/renderer-shell';
import { bootChunks } from './scripts/boot-chunks';
import { chunkPrefetchPlugin } from './scripts/chunk-prefetch';
import { linkedModuleRoots, otherDriveAssets } from './scripts/dev-linked-assets';
import { cssSubjectBuckets } from './scripts/css-subject-buckets';
import { cssTouchHover } from './scripts/css-touch-hover';
import { appMetaPlugin } from './scripts/app-meta.mjs';
import { computerSourceVitePlugin } from './scripts/computer-source-assets.mjs';
import { remoteWebrtcSenderCspPlugin } from './scripts/remote-webrtc-sender-csp.mjs';
import {
  MONACO_TYPESCRIPT_CONTRIBUTION,
  MONACO_TYPESCRIPT_STUB,
  monacoTypescriptExternalEsbuildPlugin,
} from './scripts/monaco-typescript-external.mjs';

// Browser builds for scripted inline charts and off-screen Mermaid exports,
// emitted as asset files under out/main/assets/ and read from disk on demand
// instead of staying pinned in V8 as JS string modules.
const visualizeVendorAssets = (assets: ReadonlyArray<{ fileName: string; source: string }>): Plugin => ({
  name: 'mixdog-visualize-vendor-assets',
  generateBundle() {
    for (const asset of assets) {
      const sourcePath = resolve(__dirname, asset.source);
      this.addWatchFile(sourcePath);
      this.emitFile({
        type: 'asset',
        fileName: asset.fileName,
        source: readFileSync(sourcePath),
      });
    }
  },
});
const visualizeAssetsPlugin = visualizeVendorAssets([
  { fileName: 'assets/echarts.min.js', source: 'node_modules/echarts/dist/echarts.min.js' },
  { fileName: 'assets/mermaid.min.js', source: 'node_modules/mermaid/dist/mermaid.min.js' },
]);

// Each native-UI language as its own asset (out/main/assets/native-ui/<language>.json): main reads the one it speaks
// (src/main/native-ui.ts) instead of carrying every translation in its bundle.
const nativeUiCatalogAssets: Plugin = {
  name: 'mixdog-native-ui-catalog-assets',
  generateBundle() {
    const source = resolve(__dirname, 'src/shared/native-ui-catalogs.json');
    this.addWatchFile(source);
    const catalogs = JSON.parse(readFileSync(source, 'utf8')) as Record<string, Record<string, string>>;
    for (const [language, catalog] of Object.entries(catalogs)) {
      this.emitFile({ type: 'asset', fileName: `assets/native-ui/${language}.json`, source: JSON.stringify(catalog) });
    }
  },
};

const buildInputsManifestPath = process.env.MIXDOG_BUILD_INPUTS_MANIFEST
  ? resolve(process.env.MIXDOG_BUILD_INPUTS_MANIFEST)
  : null;

function walkFilesAndDirs(dir: string, files: Set<string>, dirs: Set<string>): void {
  if (!existsSync(dir)) return;
  const resolvedDir = resolve(dir);
  dirs.add(resolvedDir);
  for (const entry of readdirSync(resolvedDir, { withFileTypes: true })) {
    const child = join(resolvedDir, entry.name);
    if (entry.isDirectory()) walkFilesAndDirs(child, files, dirs);
    else if (entry.isFile()) files.add(child);
  }
}

function recordBuildInputsPlugin(
  target: 'main' | 'preload' | 'renderer',
  extras: { publicDir?: string; watchDirs?: string[] } = {},
): Plugin | null {
  if (!buildInputsManifestPath) return null;
  const globDirs = new Set<string>();
  const stripQuery = (id: string): string => id.split(/[?#]/, 1)[0];
  return {
    name: `mixdog-record-build-inputs-${target}`,
    transform(code, id) {
      if (!code.includes('import.meta.glob')) return null;
      const cleanId = stripQuery(id);
      if (!cleanId || cleanId.startsWith('\0') || /[\\/]node_modules[\\/]/.test(cleanId)) return null;
      const pattern = /import\.meta\.glob\s*\(\s*['"]([^'"]+)['"]/g;
      let match: RegExpExecArray | null;
      while ((match = pattern.exec(code)) !== null) {
        const raw = match[1];
        const globStart = raw.search(/[*?[{!]/);
        const prefix = globStart >= 0 ? raw.slice(0, globStart) : raw;
        const base = resolve(dirname(cleanId), prefix.endsWith('/') ? prefix : dirname(prefix));
        if (existsSync(base)) globDirs.add(base);
      }
      return null;
    },
    writeBundle() {
      const files = new Set<string>([
        resolve(__dirname, 'electron.vite.config.ts'),
        resolve(__dirname, 'package.json'),
      ]);
      const dirs = new Set<string>([...globDirs, ...(extras.watchDirs ?? [])]);
      for (const raw of [...this.getModuleIds(), ...this.getWatchFiles()]) {
        if (!raw || raw.startsWith('\0')) continue;
        const clean = stripQuery(raw);
        if (!clean) continue;
        try {
          const st = statSync(clean);
          if (st.isFile()) files.add(realpathSync(clean));
        } catch {
          // Ignore virtual or non-file ids.
        }
      }
      if (extras.publicDir) walkFilesAndDirs(extras.publicDir, files, dirs);

      const fileSnapshots: Record<string, { size: number; mtimeMs: number }> = {};
      for (const file of [...files].sort()) {
        try {
          const st = statSync(file);
          if (st.isFile()) fileSnapshots[file] = { size: st.size, mtimeMs: st.mtimeMs };
        } catch {
          // Ignore unreadable entry.
        }
      }
      const dirSnapshots: Record<string, string[]> = {};
      for (const dir of [...dirs].sort()) {
        try {
          dirSnapshots[dir] = readdirSync(dir).sort();
        } catch {
          // Ignore unreadable directory.
        }
      }

      mkdirSync(dirname(buildInputsManifestPath), { recursive: true });
      let current: Record<string, unknown> = {};
      try {
        current = JSON.parse(readFileSync(buildInputsManifestPath, 'utf8'));
      } catch {
        current = {};
      }
      current[target] = { files: fileSnapshots, dirs: dirSnapshots };
      const tmp = `${buildInputsManifestPath}.${process.pid}.${target}.tmp`;
      writeFileSync(tmp, JSON.stringify(current));
      renameSync(tmp, buildInputsManifestPath);
    },
  };
}

const selectedBuildTargets = new Set(
  String(process.env.MIXDOG_ELECTRON_BUILD_TARGETS || '')
    .split(',')
    .map((value) => value.trim())
    .filter(Boolean),
);
const buildTargetEnabled = (target: 'main' | 'preload' | 'renderer'): boolean =>
  selectedBuildTargets.size === 0 || selectedBuildTargets.has(target);

const unminified = process.env.MIXDOG_DEV_UNMINIFIED === '1';

const devRendererPort = (() => {
  const raw = process.env.MIXDOG_DEV_RENDERER_PORT;
  if (!raw) return undefined;
  const port = Number(raw);
  if (!Number.isInteger(port) || port < 1 || port > 65535) {
    throw new Error(`MIXDOG_DEV_RENDERER_PORT must be an integer from 1 to 65535, got ${JSON.stringify(raw)}.`);
  }
  return port;
})();

const localFontDisplayFallback: Plugin = {
  name: 'mixdog-local-font-display-fallback',
  enforce: 'pre',
  transform(code, id) {
    // Pretendard needs swap: blocking a new Hangul subset blanks the whole input run in Chromium.
    if (!/[\\/]node_modules[\\/]@fontsource-variable[\\/].*\.css(?:\?|$)/.test(id)) {
      return null;
    }
    if (!code.includes('font-display')) return null;
    return { code: code.replace(/font-display:\s*swap/gi, 'font-display: fallback'), map: null };
  },
};

const inlineBootScript: Plugin = {
  name: 'mixdog-inline-boot-script',
  transformIndexHtml: {
    // Inline before Vite classifies script URLs; the classic first-paint
    // script is deliberately not a module and must not enter its bundler.
    order: 'pre',
    handler(html) {
      const source = readFileSync(
        resolve(__dirname, 'src/renderer/public/boot.js'),
        'utf8',
      );
      return html.replace(
        '<script src="./boot.js"></script>',
        `<script>${source}</script>`,
      );
    },
  },
};

// Order matters: HTTP/1.1 gives a phone six connections served first come, first served.
// The relay transport graph is ~20 KB brotli against ~450 KB for the rest (phone trace: connecting@1109 ms).
const FIRST_SCREEN_TRANSPORT_CHUNK = 'remote-shim';
const FIRST_SCREEN_ROOT_CHUNKS = [
  FIRST_SCREEN_TRANSPORT_CHUNK,
  'mobile-surface',
  'i18n',
  'bootstrap',
  // A restored Markdown conversation must be complete when the shell reveals.
  // It follows every shell-critical chunk so bootstrap and React keep the
  // first connection slots.
  'MarkdownBody',
] as const;
// The heaviest shell-critical modules outrank the rest of the fan-out, as
// does the entry + transport graph that has to evaluate before the relay
// socket can open.
const FIRST_SCREEN_HIGH_PRIORITY_CHUNKS = new Set(['bootstrap', 'react-core', 'react-vendor', 'ui-vendor']);
const FIRST_SCREEN_LOCALE_CHUNKS = {
  de: 'de',
  es: 'es',
  fr: 'fr',
  it: 'it',
  ja: 'ja',
  ko: 'ko',
  'pt-BR': 'pt-BR',
  ru: 'ru',
  vi: 'vi',
  'zh-CN': 'zh-CN',
  'zh-TW': 'zh-TW',
} as const;
const DESKTOP_FIRST_SCREEN_ROOTS = [
  { name: 'i18n', file: 'src/renderer/i18n.ts' },
  { name: 'install', file: 'src/renderer/core-direct/install.ts' },
  { name: 'boot-session-read', file: 'src/renderer/boot-session-read.ts' },
  { name: 'bootstrap', file: 'src/renderer/bootstrap.tsx' },
] as const;
const DESKTOP_FIRST_SCREEN_HIGH_PRIORITY_CHUNKS = new Set([
  'i18n',
  'install',
  'boot-session-read',
  'bootstrap',
  'react-core',
  'react-vendor',
  'ui-vendor',
]);
// Launch faces always consumed on the packaged desktop first frame:
// Pretendard 89/90 ('글'/'한') + JetBrains Mono Latin (bootstrap.tsx),
// Pretendard 91 (Latin + top Hangul when using the built-in UI stack),
// and codicon (always-visible chrome icons, font-display: block).
const DESKTOP_CRITICAL_FONT_SPECS = [
  { pattern: /(?:^|\/)jetbrains-mono-latin-wght-normal(?:-[^/?#]+)?\.woff2$/i, type: 'font/woff2' },
  { pattern: /(?:^|\/)PretendardVariable\.subset\.89(?:-[^/?#]+)?\.woff2$/i, type: 'font/woff2' },
  { pattern: /(?:^|\/)PretendardVariable\.subset\.90(?:-[^/?#]+)?\.woff2$/i, type: 'font/woff2' },
  { pattern: /(?:^|\/)PretendardVariable\.subset\.91(?:-[^/?#]+)?\.woff2$/i, type: 'font/woff2', role: 'ui' },
  { pattern: /(?:^|\/)codicon(?:-[^/?#]+)?\.ttf$/i, type: 'font/ttf' },
] as const;

type FirstScreenBundle = Record<string, OutputChunk | OutputAsset>;

function normalizeModulePath(value: string): string {
  return resolve(value).replace(/\\/g, '/').toLowerCase();
}

export function injectFirstScreenHints(
  rawHtml: string,
  bundle: FirstScreenBundle | undefined,
  options: { desktopDir?: string; publicDir?: string; warn?: (message: string) => void } = {},
): string {
  const placeholder = '<!--mixdog-first-screen-->';
  if (!rawHtml.includes(placeholder)) return rawHtml;
  // The dev server has no bundle: the entry is served unhashed and the
  // hints would name files that do not exist yet.
  if (!bundle) return rawHtml.replace(placeholder, '');
  const desktopDir = options.desktopDir ?? __dirname;
  const warn = options.warn ?? ((message: string) => console.warn(message));
  const desktopHints: string[] = [];
  const html = rawHtml.replace(/[ \t]*<link\b[^>]*\bdata-mixdog-surface="desktop"[^>]*>\r?\n?/g, (tag) => {
    desktopHints.push(tag.trim().replace(/\s*\/>$/, '>'));
    return '';
  });
  const chunks = Object.values(bundle).filter((output): output is OutputChunk => output.type === 'chunk');
  const chunkByName = new Map(chunks.map((chunk) => [chunk.name, chunk]));
  // The app's entry, not the desktop pet window's (desktop-pet.html), the
  // live-view sender's (remote-webrtc-sender.html), the direct-transport
  // peer host's (remote-transport-peer.html) or a separate window's (separate.html).
  const entry =
    chunks.find((chunk) => chunk.isEntry && /[\\/]index\.html$/i.test(chunk.facadeModuleId ?? ''))
    ?? chunks.find(
      (chunk) =>
        chunk.isEntry
        && !/desktop-pet|remote-webrtc-sender|remote-transport-peer|separate/.test(chunk.facadeModuleId ?? ''),
    );
  const roots = FIRST_SCREEN_ROOT_CHUNKS.flatMap((name) => chunkByName.get(name) ?? []);
  // Pre-order walk of the static graph: each chunk precedes its imports,
  // and every chunk carries the stylesheets Vite would otherwise attach
  // only when its dynamic import runs.
  const modules: OutputChunk[] = [];
  const styles = new Set<string>();
  const visit = (chunk: OutputChunk): void => {
    if (modules.includes(chunk)) return;
    modules.push(chunk);
    chunk.viteMetadata?.importedCss.forEach((fileName) => styles.add(fileName));
    for (const fileName of chunk.imports) {
      const imported = bundle[fileName];
      if (imported?.type === 'chunk') visit(imported);
    }
  };
  if (entry) visit(entry);
  const entryStaticChunks = new Set(modules);
  const transport = chunkByName.get(FIRST_SCREEN_TRANSPORT_CHUNK);
  if (transport) visit(transport);
  // Everything walked so far is what must evaluate before the socket opens.
  const transportPath = new Set(modules);
  roots.forEach(visit);
  const styleHints = [...styles].map(
    (fileName) => `<link rel="stylesheet" fetchpriority="high" href="./${fileName}">`,
  );
  const moduleHints = modules.map(
    (chunk) => `<link rel="modulepreload" crossorigin`
      + `${FIRST_SCREEN_HIGH_PRIORITY_CHUNKS.has(chunk.name) || transportPath.has(chunk)
        ? ' fetchpriority="high"'
        : ''}`
      + ` href="./${chunk.fileName}">`,
  );
  const localeChunkFor = (name: string): OutputChunk | undefined =>
    chunks.find((chunk) => chunk.name === name
      && /[\\/]src[\\/]renderer[\\/]locales[\\/][^\\/]+\.json$/.test(chunk.facadeModuleId ?? ''));
  const localeHints = Object.entries(FIRST_SCREEN_LOCALE_CHUNKS).flatMap(([language, name]) => {
    const fileName = localeChunkFor(name)?.fileName;
    return fileName
      ? [`<link rel="modulepreload" crossorigin data-mixdog-locale="${language}"`
        + ` href="./${fileName}">`]
      : [];
  });

  // Desktop-only preloads overlap required Electron bootstrap chunks, chosen
  // locale, stylesheets (preloaded as style so Vite keeps exact cascade order
  // and load awaiting) and critical launch fonts without touching phones.
  const desktopRootFor = (root: (typeof DESKTOP_FIRST_SCREEN_ROOTS)[number]): OutputChunk | undefined => {
    const target = normalizeModulePath(resolve(desktopDir, root.file));
    return (
      chunks.find((chunk) => chunk.facadeModuleId && normalizeModulePath(chunk.facadeModuleId) === target)
      ?? chunks.find((chunk) => chunk.moduleIds?.some((id) => normalizeModulePath(id) === target))
      ?? chunkByName.get(root.name)
    );
  };
  const desktopRoots = DESKTOP_FIRST_SCREEN_ROOTS.flatMap((root) => desktopRootFor(root) ?? []);
  const desktopModules: OutputChunk[] = [];
  const desktopSeen = new Set<OutputChunk>();
  const desktopStyles = new Set<string>();
  const visitDesktop = (chunk: OutputChunk): void => {
    if (desktopSeen.has(chunk)) return;
    desktopSeen.add(chunk);
    // Vite already emits <script type="module"> and <link rel="modulepreload">
    // for the entry and its static imports right after boot.js.
    if (!entryStaticChunks.has(chunk)) desktopModules.push(chunk);
    chunk.viteMetadata?.importedCss.forEach((fileName) => desktopStyles.add(fileName));
    for (const fileName of chunk.imports) {
      const imported = bundle[fileName];
      if (imported?.type === 'chunk') visitDesktop(imported);
    }
  };
  desktopRoots.forEach(visitDesktop);
  const orderedDesktopStyles = [...desktopStyles].sort((a, b) => {
    const aFont = /(?:^|\/)font-faces(?:-[^/]+)?\.css$/i.test(a) ? 0 : 1;
    const bFont = /(?:^|\/)font-faces(?:-[^/]+)?\.css$/i.test(b) ? 0 : 1;
    return aFont - bFont;
  });
  const desktopStyleHints = orderedDesktopStyles.map(
    (fileName) => `<link rel="preload" as="style" crossorigin fetchpriority="high"`
      + ` data-mixdog-surface="desktop" href="./${fileName}">`,
  );
  const desktopModuleHints = desktopModules.map(
    (chunk) => `<link rel="modulepreload" crossorigin`
      + `${DESKTOP_FIRST_SCREEN_HIGH_PRIORITY_CHUNKS.has(chunk.name) ? ' fetchpriority="high"' : ''}`
      + ` data-mixdog-surface="desktop" href="./${chunk.fileName}">`,
  );
  const desktopLocaleHints = Object.entries(FIRST_SCREEN_LOCALE_CHUNKS).flatMap(([language, name]) => {
    const fileName = localeChunkFor(name)?.fileName;
    return fileName
      ? [`<link rel="modulepreload" crossorigin fetchpriority="high" data-mixdog-surface="desktop"`
        + ` data-mixdog-locale="${language}" href="./${fileName}">`]
      : [];
  });
  const seenDesktopFonts = new Set<string>(
    desktopHints.flatMap((tag) => {
      const hrefMatch = /\bhref="([^"]+)"/.exec(tag);
      return hrefMatch ? [hrefMatch[1]] : [];
    }),
  );
  const desktopFontHints: string[] = [];
  for (const cssFileName of orderedDesktopStyles) {
    if (!/(?:^|\/)font-faces(?:-[^/]+)?\.css$/i.test(cssFileName)) continue;
    const asset = bundle[cssFileName];
    if (asset?.type !== 'asset') continue;
    const cssText = typeof asset.source === 'string'
      ? asset.source
      : Buffer.from(asset.source).toString('utf8');
    const cssDir = posix.dirname(cssFileName.replace(/\\/g, '/'));
    const urlPattern = /url\(\s*(['"]?)([^'")]+)\1\s*\)/g;
    let match: RegExpExecArray | null;
    while ((match = urlPattern.exec(cssText)) !== null) {
      const rawUrl = match[2].trim();
      if (!rawUrl || /^(?:data:|https?:|\/)/i.test(rawUrl)) continue;
      const queryIndex = rawUrl.search(/[?#]/);
      const relPath = queryIndex >= 0 ? rawUrl.slice(0, queryIndex) : rawUrl;
      const suffix = queryIndex >= 0 ? rawUrl.slice(queryIndex) : '';
      const bundlePath = posix.normalize(cssDir === '.' ? relPath : posix.join(cssDir, relPath));
      if (bundlePath.startsWith('../') || !(bundlePath in bundle)) continue;
      const spec = DESKTOP_CRITICAL_FONT_SPECS.find((candidate) => candidate.pattern.test(bundlePath));
      if (!spec) continue;
      const href = `./${bundlePath}${suffix}`;
      if (seenDesktopFonts.has(href)) continue;
      seenDesktopFonts.add(href);
      desktopFontHints.push(
        `<link rel="preload" href="${href}" as="font" type="${spec.type}" crossorigin`
          + `${'role' in spec ? ` data-mixdog-font-role="${spec.role}"` : ''}`
          + ' data-mixdog-surface="desktop">',
      );
    }
  }

  // Renaming a first-screen root is not an error, but silently losing the
  // hint would put the serial boot back without anyone noticing.
  if (!entry
    || roots.length !== FIRST_SCREEN_ROOT_CHUNKS.length
    || styles.size === 0
    || desktopHints.length === 0
    || desktopRoots.length !== DESKTOP_FIRST_SCREEN_ROOTS.length
    || desktopStyles.size === 0
    || desktopFontHints.length !== DESKTOP_CRITICAL_FONT_SPECS.length
    || localeHints.length !== Object.keys(FIRST_SCREEN_LOCALE_CHUNKS).length) {
    warn(
      `[mixdog] first-screen hints matched ${entry ? 1 : 0}/1 entry,`
      + ` ${roots.length}/${FIRST_SCREEN_ROOT_CHUNKS.length} web roots, ${styles.size} web styles,`
      + ` ${desktopRoots.length}/${DESKTOP_FIRST_SCREEN_ROOTS.length} desktop roots,`
      + ` ${desktopStyles.size} desktop styles,`
      + ` ${desktopHints.length} desktop hints,`
      + ` ${desktopFontHints.length}/${DESKTOP_CRITICAL_FONT_SPECS.length} desktop fonts`
      + ` and ${localeHints.length}/${Object.keys(FIRST_SCREEN_LOCALE_CHUNKS).length} locales;`
      + ' the app boots the missing ones serially.',
    );
  }
  const hints = [
    ...styleHints,
    ...moduleHints,
    ...localeHints,
    ...desktopStyleHints,
    ...desktopLocaleHints,
    ...desktopModuleHints,
    ...desktopFontHints,
    ...desktopHints,
  ].join('');
  return stampRendererShell(html.replace(
    placeholder,
    hints ? `<template id="mixdog-first-screen">${hints}</template>` : '',
  ), bundle, options.publicDir);
}

const rendererPublicDir = resolve(__dirname, 'src/renderer/public');

/** The first-screen modules of index.html, inert: boot.js in separate.html reads from them that the first paint the main
 *  window recorded (skin, user theme) is of this build. */
function bootSignature(bundle: FirstScreenBundle | undefined): string {
  if (!bundle) return '';
  const index = readFileSync(resolve(__dirname, 'src/renderer/index.html'), 'utf8');
  const hinted = injectFirstScreenHints(index, bundle, { publicDir: rendererPublicDir, warn: () => undefined });
  const links = [...hinted.matchAll(/<link rel="modulepreload"[^>]* (href="[^"]+")>/g)];
  return `<template id="mixdog-first-screen">${links.map(([, href]) => `<link rel="modulepreload" ${href}>`).join('')}</template>`;
}
const firstScreenHints: Plugin = {
  name: 'mixdog-first-screen-hints',
  enforce: 'post',
  transformIndexHtml: {
    order: 'post',
    handler(html, context) {
      const bundle = context.bundle as FirstScreenBundle | undefined;
      return injectFirstScreenHints(html, bundle, {
        desktopDir: __dirname,
        publicDir: rendererPublicDir,
      }).replace('<!--mixdog-boot-signature-->', () => bootSignature(bundle));
    },
  },
};

// Each isolated dev instance optimizes renderer deps into its own cache: a
// shared node_modules/.vite re-optimized by one dev server invalidates the
// modules another (the 9342 app) is serving and forces it to reload.
const devViteCacheDir = process.env.MIXDOG_DEV_VITE_CACHE_DIR;

export default defineConfig({
  main: buildTargetEnabled('main') ? {
    // qrcode is bundled, not resolved from the shipped node_modules: an
    // installed shell once lost its transitive deps (dijkstrajs, pngjs) and
    // the pairing QR silently never rendered. Pure JS, so bundling is safe.
    plugins: [
      computerSourceVitePlugin(),
      visualizeAssetsPlugin,
      nativeUiCatalogAssets,
      externalizeDepsPlugin({ exclude: ['qrcode'] }),
      recordBuildInputsPlugin('main'),
    ].filter(Boolean) as Plugin[],
    esbuild: { keepNames: true },
    build: {
      reportCompressedSize: false,
      minify: unminified ? false : 'esbuild',
      rollupOptions: {
        input: {
          index: resolve(__dirname, 'src/main/index.ts'),
          'capture-window': resolve(__dirname, 'src/main/capture-window.ts'),
        },
      },
    },
  } : undefined,
  preload: buildTargetEnabled('preload') ? {
    plugins: [externalizeDepsPlugin(), recordBuildInputsPlugin('preload')].filter(Boolean) as Plugin[],
    esbuild: { keepNames: true },
    build: {
      reportCompressedSize: false,
      minify: unminified ? false : 'esbuild',
      rollupOptions: {
        input: {
          index: resolve(__dirname, 'src/preload/index.ts'),
          'computer-overlay': resolve(__dirname, 'src/preload/computer-overlay.ts'),
          'remote-window': resolve(__dirname, 'src/preload/remote-window.ts'),
          'browser-page': resolve(__dirname, 'src/preload/browser-page.ts'),
          'browser-site': resolve(__dirname, 'src/preload/browser-site.ts'),
          'desktop-pet': resolve(__dirname, 'src/preload/desktop-pet.ts'),
          // Main's own confirm surface, e.g. "Allow all actions" (main/developer-risk-confirm.ts).
          'host-confirm': resolve(__dirname, 'src/preload/host-confirm.ts'),
          // The hidden WebRTC live-view sender (main/remote-webrtc/sender-window.ts).
          'remote-webrtc-sender': resolve(__dirname, 'src/preload/remote-webrtc-sender.ts'),
          // The hidden direct-transport peer host (main/remote-transport/peer-window.ts).
          'remote-transport-peer': resolve(__dirname, 'src/preload/remote-transport-peer.ts'),
        },
        output: {
          // Sandboxed Electron preloads run through the CommonJS preload
          // loader even though the application package is ESM.
          format: 'cjs',
          entryFileNames: '[name].js',
        },
      },
    },
  } : undefined,
  renderer: buildTargetEnabled('renderer') ? {
    // The relay/VPS serves this renderer as an installable web app. Keep the
    // manifest, icon and network-only service worker at stable root paths.
    publicDir: rendererPublicDir,
    ...(devViteCacheDir ? { cacheDir: resolve(devViteCacheDir) } : {}),
    json: { namedExports: false, stringify: true },
    resolve: {
      alias: [
        {
          // Vite's `browser` condition selects a document.createElement decoder inside Web Workers;
          // the default/worker entry is API-equivalent without a DOM global.
          find: /^decode-named-character-reference$/,
          replacement: resolve(
            __dirname,
            'node_modules/decode-named-character-reference/index.js',
          ),
        },
        {
          // Vite's `browser` condition selects a DOMParser implementation that crashes in the Markdown Web Worker;
          // the package exports this default entry for `worker`.
          find: /^hast-util-from-html-isomorphic$/,
          replacement: resolve(
            __dirname,
            'node_modules/hast-util-from-html-isomorphic/index.js',
          ),
        },
        {
          // Project intelligence is provided by the main-process LSP. Keep
          // Monaco's TypeScript tokenizer while omitting its duplicate 13 MB
          // language-service worker contribution.
          find: MONACO_TYPESCRIPT_CONTRIBUTION,
          replacement: MONACO_TYPESCRIPT_STUB,
        },
        {
          // Share the renderer's single lowlight instance across Markdown and
          // @git-diff-view instead of eagerly instantiating createLowlight(all);
          // non-common grammars load on demand in shared-lowlight-extra.ts.
          find: /^@git-diff-view\/lowlight$/,
          replacement: resolve(__dirname, 'src/renderer/shared-diff-lowlight.ts'),
        },
      ],
    },
    // Vite otherwise discovers Monaco on the first file open and unified/remark on the first
    // Markdown response, stalling the dev server or reloading the renderer.
    optimizeDeps: {
      // resolve.alias does not reach the optimizer's esbuild pass.
      esbuildOptions: { plugins: [monacoTypescriptExternalEsbuildPlugin()] },
      include: [
        '@monaco-editor/react',
        'monaco-editor',
        'unified',
        'remark-parse',
        'remark-rehype',
        'remark-gfm',
        'remark-math',
        'rehype-katex',
        'rehype-highlight',
      ],
    },
    worker: {
      format: 'es',
    },
    build: {
      // Electron 40 ships Chromium 144, so the controlled desktop runtime can
      // use native module preloads without Vite's compatibility polyfill.
      target: 'chrome144',
      reportCompressedSize: false,
      // electron-vite defaults the renderer to minify:false (~35% more brotli bytes); build.cssMinify follows this value.
      minify: unminified ? false : 'esbuild',
      modulePreload: { polyfill: false },
      rollupOptions: {
        input: {
          index: resolve(__dirname, 'src/renderer/index.html'),
          // The always-on-top desktop pet window (main/desktop-pet-window.ts).
          'desktop-pet': resolve(__dirname, 'src/renderer/desktop-pet.html'),
          // The hidden WebRTC live-view sender window (main/remote-webrtc/sender-window.ts).
          'remote-webrtc-sender': resolve(__dirname, 'src/renderer/remote-webrtc-sender.html'),
          // The hidden direct-transport peer host window (main/remote-transport/peer-window.ts).
          'remote-transport-peer': resolve(__dirname, 'src/renderer/remote-transport-peer.html'),
          // One part of the app in a window of its own (main/separate).
          separate: resolve(__dirname, 'src/renderer/separate.html'),
        },
        output: {
          // The first screen in few files (scripts/boot-chunks.ts), the same ones for the desktop and the web.
          onlyExplicitManualChunks: true,
          manualChunks: bootChunks({
            root: resolve(__dirname, 'src/renderer'),
            // What src/renderer/main.tsx imports, in its order.
            pages: {
              desktop: [
                ['index.html'],
                ['i18n.ts'],
                ['core-direct/install.ts'],
                ['boot-session-read.ts', 'bootstrap.tsx'],
              ],
              web: [
                ['index.html'],
                ['mobile-surface.ts'],
                [
                  'remote-shim.ts',
                  'markdown-body-loader.ts',
                  'MarkdownBody.tsx',
                  'native-download-hook.ts',
                  'i18n.ts',
                  'font-faces-styles.ts',
                  'bootstrap-styles.ts',
                ],
                ['bootstrap.tsx'],
              ],
              pet: [['desktop-pet.html']],
              sender: [['remote-webrtc-sender.html']],
              peer: [['remote-transport-peer.html']],
            },
            apps: ['desktop', 'web'],
            opensPanes: ['MarkdownBody.tsx', 'bootstrap.tsx'],
            guests: { pages: ['separate.html'], mounts: ['bootstrap.tsx'] },
            names: {
              'i18n.ts': 'i18n',
              'core-direct/install.ts': 'install',
              'boot-session-read.ts': 'boot-session-read',
              'bootstrap.tsx': 'bootstrap',
              'mobile-surface.ts': 'mobile-surface',
              'remote-shim.ts': 'remote-shim',
              'markdown-body-loader.ts': 'markdown-body-loader',
              'MarkdownBody.tsx': 'MarkdownBody',
              'native-download-hook.ts': 'native-download-hook',
              // Font faces and @property rules build into their own stylesheet:
              // in the app sheet, every breakpoint a window drag crossed rebuilt
              // them, relaying out all text (see src/renderer/font-faces.css).
              'font-faces-styles.ts': 'font-faces',
              'bootstrap-styles.ts': 'bootstrap-styles',
            },
            // React moves far less often than app code: keeping it in its own
            // chunk lets a phone reuse the cached copy across app updates
            // instead of re-downloading it inside the main bundle.
            vendors: {
              // What ui-vendor needs of React, without the renderer, which the language and the connection start without.
              'react-core':
                /\/node_modules\/(?:react\/(?:index|cjs\/react\.[a-z]+)|react-dom\/(?:index|cjs\/react-dom\.[a-z]+))\.js/,
              'react-vendor': /\/node_modules\/(?:react-dom|scheduler)\//,
              'ui-vendor': /\/node_modules\/(?:@tanstack\/(?:react-virtual|virtual-core)|i18next|lucide-react)\//,
            },
          }),
        },
      },
    },
    // Selectors whose subject is a bare multi-argument `:is()` are spelled out
    // so the style engine keys each arm on its own subject instead of trying
    // it on every element (scripts/css-subject-buckets.ts). What is meant for
    // a mouse at rest is off under a finger (scripts/css-touch-hover.ts).
    css: { postcss: { plugins: [cssSubjectBuckets(), cssTouchHover()] } },
    plugins: [
      localFontDisplayFallback,
      inlineBootScript,
      remoteWebrtcSenderCspPlugin(),
      firstScreenHints,
      // Chunks the idle lane downloads ahead of time; each is evaluated on its
      // first open (use-app-boot.ts).
      chunkPrefetchPlugin({
        diff: resolve(__dirname, 'src/renderer/DiffView.lazy.tsx'),
        terminal: resolve(__dirname, 'src/renderer/TerminalPane.tsx'),
        browser: resolve(__dirname, 'src/renderer/BrowserPane.lazy.tsx'),
        visualize: resolve(__dirname, 'src/renderer/VisualizePane.tsx'),
        editor: resolve(__dirname, 'src/renderer/EditorPane.lazy.tsx'),
        settings: resolve(__dirname, 'src/renderer/settings/SettingsView.tsx'),
        studio: resolve(__dirname, 'src/renderer/StudioView.tsx'),
        'session-goal': resolve(__dirname, 'src/renderer/SessionGoalIsland.tsx'),
        'utility-dock': resolve(__dirname, 'src/renderer/UtilityDock.tsx'),
        'usage-flyout': resolve(__dirname, 'src/renderer/SidebarUsage.tsx'),
        'sidebar:projects': resolve(__dirname, 'src/renderer/ProjectsView.tsx'),
        'sidebar:workflows': resolve(__dirname, 'src/renderer/WorkflowsView.tsx'),
        'sidebar:extensions': resolve(__dirname, 'src/renderer/ExtensionsView.tsx'),
        'sidebar:skills': resolve(__dirname, 'src/renderer/SkillsView.tsx'),
        'sidebar:schedules': resolve(__dirname, 'src/renderer/SchedulesView.tsx'),
        'sidebar:webhooks': resolve(__dirname, 'src/renderer/WebhooksView.tsx'),
      }),
      react(),
      // A font of a package that really lives on another drive (a linked node_modules): scripts/dev-linked-assets.ts.
      otherDriveAssets(isFileLoadingAllowed),
      recordBuildInputsPlugin('renderer', { publicDir: rendererPublicDir, watchDirs: [resolve(__dirname, '../../changelog')] }),
      appMetaPlugin(),
      {
        name: 'mixdog-renderer-build-mode-marker',
        closeBundle() {
          const outDir = resolve(__dirname, 'out');
          mkdirSync(outDir, { recursive: true });
          writeFileSync(
            join(outDir, '.renderer-build-mode.json'),
            `${JSON.stringify({ minified: !unminified })}\n`
          );
        },
      },
    ].filter(Boolean) as Plugin[],
    server: {
      host: '127.0.0.1',
      ...(devRendererPort ? { port: devRendererPort, strictPort: true } : {}),
      // The changelogs (repo-root CHANGELOG.md and changelog/*.md) load at
      // runtime, which the dev server only serves from allowed folders.
      // The real location of a linked node_modules: Vite names a package's fonts by it (scripts/dev-linked-assets.ts).
      fs: { allow: [searchForWorkspaceRoot(__dirname), resolve(__dirname, '../../changelog'), ...linkedModuleRoots(__dirname)] },
    },
  } : undefined,
});

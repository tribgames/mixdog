/**
 * The app version, the changelogs the renderer shows and the picture files of their popup live in each built page
 * (#mixdog-app-meta) and in assets/changelog/, never in a chunk: a release
 * bump leaves the bundle byte-identical, so the release reuses the gate's
 * cached build and restamps only these files.
 *
 *   node scripts/app-meta.mjs --out=<desktop out dir> [--check]
 */
import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { extname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

import { DEFAULT_PICTURE, drawnName, parseChangelog, selectWhatsNew } from '../src/renderer/settings/changelog.ts';

export const APP_META_ID = 'mixdog-app-meta';
export const CHANGELOG_ASSET_DIR = 'assets/changelog';
const DEFAULT_REPO_ROOT = fileURLToPath(new URL('../../../', import.meta.url));
const ELEMENT = new RegExp(`<script type="application/json" id="${APP_META_ID}">([^<]*)</script>`);
const SHELL_VERSION = /<meta name="mixdog-shell-version" content="([a-f0-9]{64})">/;
const SHELL_BUILD = /<meta name="mixdog-shell-build" content="([a-f0-9]{64})">/;

const sha256 = (value) => createHash('sha256').update(value).digest('hex');

/** The desktop version, every changelog (`en` is CHANGELOG.md, the rest changelog/<language>.md) and the picture files
 *  this version's popup can show, by their file name. */
export function appMetaSources(repoRoot = DEFAULT_REPO_ROOT) {
  const { version } = JSON.parse(readFileSync(join(repoRoot, 'apps', 'desktop', 'package.json'), 'utf8'));
  const dir = join(repoRoot, 'changelog');
  const changelogs = { en: join(repoRoot, 'CHANGELOG.md') };
  for (const entry of readdirSync(dir, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
    if (entry.isFile() && entry.name.endsWith('.md') && !entry.name.startsWith('.')) {
      changelogs[entry.name.slice(0, -3)] = join(dir, entry.name);
    }
  }
  const items = selectWhatsNew(parseChangelog(readFileSync(changelogs.en, 'utf8')), version)?.items ?? [];
  const files = items.flatMap(({ picture }) => (picture && drawnName(picture) === null ? picture : []));
  const shown = [DEFAULT_PICTURE, ...files];
  const pictures = Object.fromEntries(shown.map((file) => [file, join(dir, 'pictures', file)]));
  return { version, changelogs, pictures };
}

export function appMetaElement(meta) {
  return `<script type="application/json" id="${APP_META_ID}">${JSON.stringify(meta).replace(/</g, '\\u003c')}</script>`;
}

const changelogModule = (text) => `export default ${JSON.stringify(text)};\n`;

const metaPages = (rendererDir) =>
  readdirSync(rendererDir)
    .filter((name) => name.endsWith('.html'))
    .flatMap((name) => {
      const path = join(rendererDir, name);
      const html = readFileSync(path, 'utf8');
      return ELEMENT.test(html) ? [{ name, path, html }] : [];
    });

/** The phone's retained shell is replaced when its release changes, so the shell version covers the metadata too. */
function restampShellVersion(html, meta) {
  const current = SHELL_VERSION.exec(html);
  if (!current) return html;
  const build = SHELL_BUILD.exec(html)?.[1];
  const base = build ?? current[1];
  const stamped = html.replace(
    SHELL_VERSION,
    () => `<meta name="mixdog-shell-version" content="${sha256(JSON.stringify([base, meta]))}">`
  );
  return build
    ? stamped
    : stamped.replace('</head>', () => `<meta name="mixdog-shell-build" content="${base}"></head>`);
}

/** Writes the current version and changelogs into a built renderer; running it again on the same sources changes nothing. */
export function stampAppMeta(rendererDir, repoRoot = DEFAULT_REPO_ROOT) {
  const { version, changelogs, pictures } = appMetaSources(repoRoot);
  const pages = metaPages(rendererDir);
  if (!pages.length) throw new Error(`No page in ${rendererDir} carries #${APP_META_ID}.`);
  const assetDir = join(rendererDir, CHANGELOG_ASSET_DIR);
  rmSync(assetDir, { recursive: true, force: true });
  mkdirSync(assetDir, { recursive: true });
  const changelog = {};
  for (const [language, file] of Object.entries(changelogs)) {
    const source = changelogModule(readFileSync(file, 'utf8'));
    const name = `${CHANGELOG_ASSET_DIR}/${language}-${sha256(source).slice(0, 16)}.js`;
    writeFileSync(join(rendererDir, name), source);
    changelog[language] = name;
  }
  const meta = { version, changelog, pictures: {} };
  for (const [file, source] of Object.entries(pictures)) {
    const bytes = readFileSync(source);
    const extension = extname(file);
    const name = `${CHANGELOG_ASSET_DIR}/${file.slice(0, -extension.length)}-${sha256(bytes).slice(0, 16)}${extension}`;
    writeFileSync(join(rendererDir, name), bytes);
    meta.pictures[file] = name;
  }
  for (const page of pages) {
    writeFileSync(
      page.path,
      restampShellVersion(
        page.html.replace(ELEMENT, () => appMetaElement(meta)),
        meta
      )
    );
  }
  return meta;
}

/** Throws unless every page reports the package version and ships the current text of every changelog and its pictures. */
export function verifyAppMeta(rendererDir, repoRoot = DEFAULT_REPO_ROOT) {
  const { version, changelogs, pictures } = appMetaSources(repoRoot);
  const pages = metaPages(rendererDir);
  if (!pages.length) throw new Error(`No page in ${rendererDir} carries #${APP_META_ID}.`);
  for (const page of pages) {
    const meta = JSON.parse(ELEMENT.exec(page.html)[1]);
    if (meta.version !== version) {
      throw new Error(`${page.name} reports version ${meta.version}, apps/desktop/package.json is ${version}.`);
    }
    const languages = Object.keys(meta.changelog ?? {}).sort();
    if (languages.join() !== Object.keys(changelogs).sort().join()) {
      throw new Error(
        `${page.name} lists changelogs [${languages}], the repository has [${Object.keys(changelogs).sort()}].`
      );
    }
    for (const [language, file] of Object.entries(changelogs)) {
      let shipped = '';
      try {
        shipped = readFileSync(join(rendererDir, meta.changelog[language]), 'utf8');
      } catch {
        /* reported below */
      }
      if (shipped !== changelogModule(readFileSync(file, 'utf8'))) {
        throw new Error(`${page.name} ships a ${language} changelog that differs from ${file}.`);
      }
    }
    for (const [file, source] of Object.entries(pictures)) {
      const name = meta.pictures?.[file];
      if (!name || !readFileSync(join(rendererDir, name)).equals(readFileSync(source))) {
        throw new Error(`${page.name} ships a ${file} that differs from ${source}.`);
      }
    }
  }
}

/** Fills each page's metadata: build output is stamped once written; the dev server serves the sources themselves. */
export function appMetaPlugin() {
  let build = false;
  return {
    name: 'mixdog-app-meta',
    configResolved(config) {
      build = config.command === 'build';
    },
    buildStart() {
      if (!build) return;
      const { changelogs, pictures } = appMetaSources();
      const files = [...Object.values(changelogs), ...Object.values(pictures)];
      for (const file of [join(DEFAULT_REPO_ROOT, 'apps', 'desktop', 'package.json'), ...files]) {
        this.addWatchFile(file);
      }
    },
    transformIndexHtml: {
      order: 'pre',
      handler(html) {
        let meta = {};
        if (!build) {
          const { version, changelogs, pictures } = appMetaSources();
          const devUrl = (file) => `/@fs/${file.replace(/\\/g, '/').replace(/^\//, '')}`;
          const urls = (files, query = '') =>
            Object.fromEntries(Object.entries(files).map(([name, file]) => [name, `${devUrl(file)}${query}`]));
          meta = { version, changelog: urls(changelogs, '?import&raw'), pictures: urls(pictures) };
        }
        return html.replace('</head>', () => `${appMetaElement(meta)}</head>`);
      },
    },
    writeBundle(options) {
      if (!build || !options.dir) return;
      stampAppMeta(options.dir);
      verifyAppMeta(options.dir);
    },
  };
}

const invokedPath = process.argv[1] ? pathToFileURL(resolve(process.argv[1])).href : '';
if (invokedPath === import.meta.url) {
  const out = process.argv.find((arg) => arg.startsWith('--out='))?.slice('--out='.length);
  if (!out) throw new Error('Usage: app-meta.mjs --out=<desktop out dir> [--check]');
  const rendererDir = resolve(out, 'renderer');
  if (!process.argv.includes('--check')) stampAppMeta(rendererDir);
  verifyAppMeta(rendererDir);
  const { version, changelog } = JSON.parse(ELEMENT.exec(metaPages(rendererDir)[0].html)[1]);
  process.stdout.write(`App metadata: v${version}, changelogs ${Object.keys(changelog).join(', ')}\n`);
}

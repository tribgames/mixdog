import { resolve } from 'node:path';
import type { Plugin } from 'vite';

/** The renderer imports the file lists from this module (src/renderer/chunk-prefetch.ts). */
export const CHUNK_PREFETCH_MODULE = 'virtual:mixdog-chunk-prefetch';
const RESOLVED = `\0${CHUNK_PREFETCH_MODULE}`;
const PLACEHOLDER = '__MIXDOG_CHUNK_PREFETCH__';
/** Reserved length of the lists' string literal: they are known only in generateBundle, after the sourcemap,
 *  so they are written into a slot of the same length and no generated position moves. */
export const CHUNK_PREFETCH_SLOT = 16384;
const SLOT = PLACEHOLDER + '_'.repeat(CHUNK_PREFETCH_SLOT - PLACEHOLDER.length);
// The literal survives minification as a plain string. The dev server has no
// bundle: the lists stay empty there. The lists share most files, so each file
// is written once and every list names its files by index.
export const CHUNK_PREFETCH_SOURCE = `const raw = "${SLOT}";\nconst packed = raw.charAt(0) === "{" ? JSON.parse(raw) : null;\nexport const chunkFiles = packed ? Object.fromEntries(Object.entries(packed.lists).map(([name, ids]) => [name, ids.map((id) => packed.files[id])])) : {};\n`;

type BundleChunk = {
  type: string;
  fileName: string;
  facadeModuleId?: string | null;
  moduleIds?: readonly string[];
  imports?: readonly string[];
  code?: string;
  viteMetadata?: { importedCss?: Set<string> };
};

const normalize = (path: string) => resolve(path).replace(/\\/g, '/').toLowerCase();

/** Every file a module's first import needs: the chunk holding it, its static
 *  imports (transitively) and their stylesheets. Dynamic imports are left out:
 *  they load on their own later. */
export function chunkFilesFor(bundle: Record<string, BundleChunk>, modulePath: string): string[] {
  const target = normalize(modulePath);
  const chunks = Object.values(bundle).filter((output) => output.type === 'chunk');
  const home =
    chunks.find((chunk) => chunk.facadeModuleId && normalize(chunk.facadeModuleId) === target) ??
    chunks.find((chunk) => chunk.moduleIds?.some((id) => normalize(id) === target));
  return home ? staticFiles(bundle, home) : [];
}

function staticFiles(bundle: Record<string, BundleChunk>, home: BundleChunk): string[] {
  const files: string[] = [];
  const styles: string[] = [];
  const visit = (fileName: string): void => {
    if (files.includes(fileName)) return;
    const chunk = bundle[fileName];
    if (chunk?.type !== 'chunk') return;
    files.push(fileName);
    for (const css of chunk.viteMetadata?.importedCss ?? []) if (!styles.includes(css)) styles.push(css);
    for (const dependency of chunk.imports ?? []) visit(dependency);
  };
  visit(home.fileName);
  return [...files, ...styles];
}

/** Exposes, per name, the built files of a lazily imported module, so a page
 *  can download them ahead of time (`<link rel="modulepreload">`) without
 *  evaluating them. */
export function chunkPrefetchPlugin(targets: Record<string, string>): Plugin {
  return {
    name: 'mixdog-chunk-prefetch',
    resolveId: (id) => (id === CHUNK_PREFETCH_MODULE ? RESOLVED : null),
    load: (id) => (id === RESOLVED ? CHUNK_PREFETCH_SOURCE : null),
    // vite:css-post deletes the JS chunks of CSS-only modules in its generateBundle; this must run after it.
    enforce: 'post',
    generateBundle: {
      order: 'post',
      handler(_options, bundle) {
        const outputs = bundle as unknown as Record<string, BundleChunk>;
        const readers = Object.values(outputs).filter(
          (output): output is BundleChunk & { code: string } => output.type === 'chunk' && !!output.code?.includes(SLOT)
        );
        if (readers.length === 0) {
          if (Object.values(outputs).some((output) => output.type === 'chunk')) {
            this.warn(`${CHUNK_PREFETCH_MODULE} was not found in the bundle; phone pane prefetch is empty.`);
          }
          return;
        }
        // A reader can only request a list after its own static imports have loaded.
        const loaded = readers.map((reader) => new Set(staticFiles(outputs, reader)));
        const lists = Object.fromEntries(
          Object.entries(targets).map(([name, path]) => [
            name,
            chunkFilesFor(outputs, path).filter((file) => !loaded.every((files) => files.has(file))),
          ])
        );
        const files = [...new Set(Object.values(lists).flat())];
        const packed = {
          files,
          lists: Object.fromEntries(
            Object.entries(lists).map(([name, list]) => [name, list.map((file) => files.indexOf(file))])
          ),
        };
        // A JSON string body is a valid body of any JS string literal here
        // (file names hold no backtick or `${`).
        const body = JSON.stringify(JSON.stringify(packed)).slice(1, -1);
        if (body.length > CHUNK_PREFETCH_SLOT) {
          const perList = Object.entries(lists)
            .map(([name, files]) => `${name}: ${files.length} files, ${JSON.stringify(files).length} chars`)
            .join('; ');
          throw new Error(
            `chunk prefetch lists (${body.length} chars) exceed CHUNK_PREFETCH_SLOT (${CHUNK_PREFETCH_SLOT}); ${perList}\n${JSON.stringify(lists, null, 1)}`
          );
        }
        const filled = body + ' '.repeat(CHUNK_PREFETCH_SLOT - body.length);
        for (const reader of readers) reader.code = reader.code.split(SLOT).join(filled);
      },
    },
  };
}

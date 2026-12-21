// `modulepreload` fetches and compiles a module off the main thread; it runs only on its first import().
import { chunkFiles } from 'virtual:mixdog-chunk-prefetch';

export type ChunkPrefetchName =
  | 'diff'
  | 'terminal'
  | 'browser'
  | 'visualize'
  | 'editor'
  | 'settings'
  | 'studio'
  | 'session-goal'
  | 'utility-dock'
  | 'usage-flyout'
  | `sidebar:${'projects' | 'workflows' | 'extensions' | 'skills' | 'schedules' | 'webhooks'}`;

const requested = new Set<string>();
const downloaded = new Set<string>();
let lists: Readonly<Record<string, readonly string[]>> = chunkFiles;

function preloadLink(file: string): Promise<void> | null {
  if (requested.has(file)) return null;
  requested.add(file);
  const link = document.createElement('link');
  if (file.endsWith('.css')) {
    // Into the HTTP cache only: a `preload` the page does not apply within
    // seconds is reported as a wasted preload, and the pane may open much later.
    link.rel = 'prefetch';
    link.setAttribute('as', 'style');
  } else {
    link.rel = 'modulepreload';
  }
  // Module requests are CORS-mode, same-origin credentials: a preload must
  // match them to be reused by the later import().
  link.crossOrigin = '';
  link.href = `./${file}`;
  return new Promise<void>((done) => {
    link.onload = () => done();
    link.onerror = () => done();
    document.head.append(link);
  });
}

/** Fetches every file `name`'s first import needs; resolves once each landed
 *  (or failed: the later import retries the request itself). */
export function fetchChunkGraph(
  name: ChunkPrefetchName,
  files: Readonly<Record<string, readonly string[]>> = lists
): Promise<void> {
  const pending = (files[name] ?? []).flatMap((file) => preloadLink(file) ?? []);
  return Promise.all(pending).then(() => undefined);
}

/** Stores every file of `name` for its first import and compiles none, one file at a time behind the page's own requests. */
export async function downloadChunkGraph(
  name: ChunkPrefetchName,
  files: Readonly<Record<string, readonly string[]>> = lists
): Promise<void> {
  for (const file of files[name] ?? []) {
    if (requested.has(file) || downloaded.has(file)) continue;
    downloaded.add(file);
    try {
      const response = await fetch(`./${file}`, { priority: 'low' });
      // The browser keeps only a file that was read to its end.
      await response.arrayBuffer();
    } catch {
      /* the later import requests it again */
    }
  }
}

/** Test seam: the built lists, which tests (like the dev server) otherwise lack. */
export function _setChunkFilesForTest(next: Readonly<Record<string, readonly string[]>>): void {
  lists = next;
  requested.clear();
  downloaded.clear();
}

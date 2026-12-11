import { preloadSyncMarkdownParser } from './markdown-worker-client';

let markdownBodyPromise: Promise<typeof import('./MarkdownBody')> | null = null;

export function preloadMarkdownBody(): Promise<typeof import('./MarkdownBody')> {
  markdownBodyPromise ||= (async () => {
    // A reply read from history shows the parse of its text: with the parser
    // loaded too, its first commit paints it.
    const [module] = await Promise.all([import('./MarkdownBody'), preloadSyncMarkdownParser()]);
    return module;
  })().catch((error) => {
    markdownBodyPromise = null;
    throw error;
  });
  return markdownBodyPromise;
}

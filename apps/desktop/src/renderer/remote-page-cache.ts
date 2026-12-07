import type { VisualizeResourceFailure } from '../shared/visualize';

const REMOTE_PAGE_CACHE_LIMIT = 6;

interface CachedRemotePage {
  srcdoc: string;
  resourceFailures: readonly VisualizeResourceFailure[];
}

/** Built remote HTML pages of one authenticated connection, keyed by tab,
 *  pane and the host's content identity, in use order. `scope` names the
 *  pairing (server, device, keys): another one drops every page, and none
 *  keeps nothing. Only page text and its build failures are kept; a page's
 *  fetch always goes over the load that asked for it. */
export function createRemotePageCache(scope: () => string | null) {
  let owner: string | null = null;
  const pages = new Map<string, Promise<CachedRemotePage>>();
  return {
    clear(): void {
      pages.clear();
    },
    /** The page for `key`, built once per connection; `build` says whether
     *  its result may be kept. Callers sharing an in-flight build all receive
     *  both `srcdoc` and its `resourceFailures`. */
    page(key: string, build: () => Promise<CachedRemotePage & { keep: boolean }>): Promise<CachedRemotePage> {
      const current = scope();
      if (current !== owner) {
        pages.clear();
        owner = current;
      }
      if (current === null) {
        return build().then(({ srcdoc, resourceFailures }) => ({ srcdoc, resourceFailures }));
      }
      const kept = pages.get(key);
      if (kept) {
        pages.delete(key);
        pages.set(key, kept);
        return kept;
      }
      const built = build();
      const entry = built.then(({ srcdoc, resourceFailures }) => ({ srcdoc, resourceFailures }));
      pages.set(key, entry);
      while (pages.size > REMOTE_PAGE_CACHE_LIMIT) pages.delete(pages.keys().next().value as string);
      const drop = () => {
        if (pages.get(key) === entry) pages.delete(key);
      };
      void built.then((page) => {
        if (!page.keep) drop();
      }, drop);
      return entry;
    },
  };
}
export type RemotePageCache = ReturnType<typeof createRemotePageCache>;

import type { VisualizePagePart, VisualizeResourceFailure } from '../shared/visualize';
import { enforceRendererCacheBudget, registerBudgetedCache } from './renderer-cache-budget';

const REMOTE_PAGE_CACHE_LIMIT = 6;
/** What the pages kept with their files, and the files themselves, may hold (a file's byte counts as half a character). */
const KEPT_PAGES_MAX_CHARS = 8 * 1024 * 1024;
const KEPT_FILES_MAX_CHARS = 8 * 1024 * 1024;
/** The largest file worth keeping. */
export const KEPT_FILE_MAX_BYTES = KEPT_FILES_MAX_CHARS;

interface CachedRemotePage {
  srcdoc: string;
  resourceFailures: readonly VisualizeResourceFailure[];
}

/** The large `data:` bodies left out of a page's text: in it each is `token`, its index in `parts` and a `z`. */
export interface RemotePageParts {
  token: string;
  parts: readonly VisualizePagePart[];
}

/** A page's text as the host sent it. */
interface RemotePageText extends RemotePageParts {
  text: string;
}

/** A file a page was built from: its version (null: the host refused it) and up to how many bytes it is wanted whole. */
export interface PageFileVersion {
  path: string;
  version: string | null;
  most: number;
}

/** A picture or sound that loads once its page is shown, and how the page asks for it: the file of a version, or large inline
 *  data of the page itself (`part`) and its type. */
export interface LateFile {
  reference: string;
  path: string;
  version?: string;
  part?: number;
  mime?: string;
  /** The page asks for it as soon as it is there. */
  soon?: boolean;
}

/** A page with what it was built from: shown again while the host names the same content for all of it. */
interface KeptRemotePage extends Omit<CachedRemotePage, 'srcdoc'> {
  /** Null when it is too long to keep: it is built again from the kept files. */
  srcdoc: string | null;
  /** The page's own path: a pane may come to show the same content of another folder. */
  rel: string;
  contentId: string;
  page: RemotePageText | null;
  late: readonly LateFile[];
  files: readonly PageFileVersion[];
  /** The files it asked for itself once it was shown. */
  fetched: readonly PageFileVersion[];
}

interface KeptRemoteFile {
  bytes: Uint8Array;
  mime: string;
  /** Of a picture as this screen fits it (remote-fitted-picture.ts): the version and drawn size of its original, and whether it is
   *  smaller than that. */
  picture?: { version: string; width?: number; height?: number; fitted: boolean };
}

const pageChars = (page: KeptRemotePage): number => (page.srcdoc?.length ?? 0) + (page.page?.text.length ?? 0);

let sequence = 0;

/** Entries in use order within `limit` characters and the renderer's shared budget. */
function createBoundedCache<T>(name: string, limit: number, entryLimit: number, chars: (value: T) => number) {
  const entries = new Map<string, T>();
  let total = 0;
  let registered = false;
  const drop = (key: string): void => {
    const value = entries.get(key);
    if (value !== undefined && entries.delete(key)) total -= chars(value);
  };
  const trim = (target: number): void => {
    for (const key of entries.keys()) {
      if (total <= target && entries.size <= entryLimit) return;
      drop(key);
    }
  };
  return {
    get(key: string): T | undefined {
      const value = entries.get(key);
      if (value !== undefined) {
        entries.delete(key);
        entries.set(key, value);
      }
      return value;
    },
    set(key: string, value: T): void {
      drop(key);
      if (chars(value) > limit) return;
      entries.set(key, value);
      total += chars(value);
      trim(limit);
      if (!registered) {
        registered = true;
        registerBudgetedCache({ name, chars: () => total, trim });
      }
      enforceRendererCacheBudget();
    },
    clear(): void {
      entries.clear();
      total = 0;
    },
  };
}

/** Built remote HTML pages of one authenticated connection, keyed by tab,
 *  pane and the host's content identity, in use order, and the files they were built from by the version the host names
 *  them with. `scope` names the pairing (server, device, keys): another one drops all of it, and none keeps nothing. In
 *  memory only (remote-conversation-privacy.ts). A kept file is handed out only for a version the host answered to the
 *  load that asks, which authorized it; what a page itself asks for goes over the load that shows it. */
export function createRemotePageCache(scope: () => string | null) {
  let owner: string | null = null;
  const pages = new Map<string, Promise<CachedRemotePage>>();
  sequence += 1;
  const kept = createBoundedCache<KeptRemotePage>(
    `remote-pages-${sequence}`,
    KEPT_PAGES_MAX_CHARS,
    REMOTE_PAGE_CACHE_LIMIT,
    pageChars
  );
  const files = createBoundedCache<KeptRemoteFile>(
    `remote-page-files-${sequence}`,
    KEPT_FILES_MAX_CHARS,
    Number.POSITIVE_INFINITY,
    (file) => Math.ceil(file.bytes.length / 2)
  );
  const clear = (): void => {
    pages.clear();
    kept.clear();
    files.clear();
  };
  /** Whether the current pairing keeps anything; another one than before starts empty. */
  const keeps = (): boolean => {
    const current = scope();
    if (current !== owner) {
      clear();
      owner = current;
    }
    return current !== null;
  };
  const keep = (key: string, page: KeptRemotePage): void => {
    if (!keeps()) return;
    const long = pageChars(page) > KEPT_PAGES_MAX_CHARS;
    kept.set(key, long ? { ...page, srcdoc: null } : page);
  };
  return {
    clear,
    /** The last page built for the pane `key`, and its keeping. */
    kept: (key: string): KeptRemotePage | undefined => (keeps() ? kept.get(key) : undefined),
    keep,
    /** Adds to the kept page of `contentId` what is known of it only since it is shown. */
    amend(key: string, contentId: string, change: (page: KeptRemotePage) => KeptRemotePage): void {
      const page = keeps() ? kept.get(key) : undefined;
      if (page?.contentId === contentId) keep(key, change(page));
    },
    /** The file of `version`, and its keeping. */
    file: (version: string): KeptRemoteFile | undefined => (keeps() ? files.get(version) : undefined),
    keepFile(version: string, file: KeptRemoteFile): void {
      if (keeps()) files.set(version, file);
    },
    /** The page for `key`, built once per connection; `build` says whether
     *  its result may be kept. Callers sharing an in-flight build all receive
     *  both `srcdoc` and its `resourceFailures`. */
    page(key: string, build: () => Promise<CachedRemotePage & { keep: boolean }>): Promise<CachedRemotePage> {
      if (!keeps()) {
        return build().then(({ srcdoc, resourceFailures }) => ({ srcdoc, resourceFailures }));
      }
      const cached = pages.get(key);
      if (cached) {
        pages.delete(key);
        pages.set(key, cached);
        return cached;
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

import { join } from 'node:path';
import type { Session, WebContents } from 'electron';
import { type BrowserPagePictures, createBrowserPageIdentityStore, trackBrowserPageIdentity } from './page-identity';
import {
  browserPageTyped,
  captureBrowserPageThumbnail,
  readBrowserFavicon,
  readBrowserPagePreview,
} from './page-identity-capture';
import { createBrowserPageIdentityFile } from './page-identity-file';
import { createBrowserPagePreviews } from './page-preview';
import { createDiskPageThumbnailStorage } from './page-thumbnail-disk';

export function createBrowserHostPageIdentity(options: {
  partitionSession: Session | (() => Session);
  directory: string;
  announce: (origin: string) => void;
  encrypt?(text: string): Promise<Buffer | null>;
  decrypt?(data: Buffer): Promise<string | null>;
}) {
  const resolveSession = (): Session =>
    typeof options.partitionSession === 'function' ? options.partitionSession() : options.partitionSession;
  // One change notice per site and tick: a load reports title, icon and
  // thumbnail in quick succession.
  const changedOrigins = new Set<string>();
  const watchers = new Set<(origin: string) => void>();
  const announceChange = (origin: string) => {
    if (!changedOrigins.size)
      setImmediate(() => {
        for (const changed of changedOrigins) {
          options.announce(changed);
          for (const watcher of watchers) watcher(changed);
        }
        changedOrigins.clear();
      });
    changedOrigins.add(origin);
  };
  const diskThumbnails = createDiskPageThumbnailStorage(join(options.directory, 'page-thumbnails'), {
    encrypt: options.encrypt,
    decrypt: options.decrypt,
    onWriteFailed: (key, url) => innerStore.dropThumbnail(key, url),
  });
  const innerStore = createBrowserPageIdentityStore({
    thumbnails: diskThumbnails,
    onChange: (origin) => {
      announceChange(origin);
      file.schedule();
    },
    onMigrated: () => {
      file.schedule();
    },
  });
  const file = createBrowserPageIdentityFile({
    store: innerStore,
    directory: options.directory,
    encrypt: options.encrypt,
    decrypt: options.decrypt,
    beforeFlush: () => diskThumbnails.settled(),
  });
  let loadStarted = false;
  const ensureLoaded = (): Promise<string[]> => {
    if (!loadStarted) {
      loadStarted = true;
      return file.ensureLoaded().then((origins) => {
        for (const origin of origins) announceChange(origin);
        return origins;
      });
    }
    return file.ensureLoaded();
  };
  const store: typeof innerStore = {
    update: (url, patch) => innerStore.update(url, patch),
    lookup: (url) => {
      void ensureLoaded();
      return innerStore.lookup(url);
    },
    snapshot: () => innerStore.snapshot(),
    restore: (saved) => innerStore.restore(saved),
    dropThumbnail: (key, url) => innerStore.dropThumbnail(key, url),
    forgetThumbnail: (url, picture) => innerStore.forgetThumbnail(url, picture),
  };
  const rawPreviews = createBrowserPagePreviews({
    ready: ensureLoaded,
    lookup: (url) => innerStore.lookup(url),
    read: (url) => readBrowserPagePreview(resolveSession(), url, innerStore.lookup(url)),
    record: (url, patch) => innerStore.update(url, patch),
  });
  const dispose = (): void => {
    changedOrigins.clear();
    rawPreviews.dispose();
    diskThumbnails.dispose();
  };
  const previews: typeof rawPreviews = {
    request: rawPreviews.request,
    dispose,
  };
  /** Each site the browser learned something of, in this process. */
  const watch = (watcher: (origin: string) => void): void => void watchers.add(watcher);
  const pictures = new WeakMap<WebContents, BrowserPagePictures>();
  const track = (guest: WebContents): void => {
    pictures.set(
      guest,
      trackBrowserPageIdentity(guest, store, {
        // The page's own session: its cookies and cache, as the page loads it.
        favicon: (url, pageUrl, timeoutMs) => readBrowserFavicon(guest.session, url, pageUrl, timeoutMs),
        thumbnail: captureBrowserPageThumbnail,
        typed: browserPageTyped,
      })
    );
  };
  // Both as `BrowserPagePictures` has them.
  const painting = (guest: WebContents): void => pictures.get(guest)?.painting();
  const handOver = (guest: WebContents): (() => void) => pictures.get(guest)?.handOver() ?? (() => undefined);
  return { store, file, previews, watch, track, painting, handOver, dispose };
}

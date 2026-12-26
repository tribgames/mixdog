import { realpathSync } from 'node:fs';
import { stat } from 'node:fs/promises';
import { extname, isAbsolute, relative, resolve, sep } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { getSharedOffscreenPartition, offscreenPageGone } from './offscreen-partition';
import { tagRendererSurface } from './process-memory-diagnostics';
import { projectEntryPathIn } from './project-entry-path';
import { CONTENT_WAIT_MS, captureWithContent } from './visualize/page-content';

/** A heavy page (inline data, a long first script) needs seconds before it draws; the card asks only once per file version. */
export const SNAPSHOT_TIMEOUT_MS = 15_000;
/** Time for scripts, fonts and images to settle after the load event. */
const SNAPSHOT_SETTLE_MS = 300;
const SNAPSHOT_MAX_WIDTH = 640;
/** Largest file rendered; a bigger one keeps its placeholder. */
const SNAPSHOT_MAX_FILE_BYTES = 8 * 1024 * 1024;
/** Largest result returned; a PNG over this is re-encoded as JPEG. */
const SNAPSHOT_MAX_RESULT_BYTES = 400 * 1024;
const CACHE_LIMIT = 48;

const HTML = new Set(['.html', '.htm']);
const IMAGE = new Set(['.png', '.jpg', '.jpeg', '.gif', '.webp', '.svg', '.bmp', '.avif']);

/** What a file can be pictured as, by extension; null for anything else. */
export function snapshotKind(path: string): 'html' | 'image' | null {
  const extension = extname(path).toLowerCase();
  if (HTML.has(extension)) return 'html';
  return IMAGE.has(extension) ? 'image' : null;
}

const canonical = (path: string): string => {
  try {
    return realpathSync(path);
  } catch {
    return resolve(path);
  }
};

/** Whether a capture may load a resource: inline `data:` / `blob:` /
 *  `about:` content, and `file:` resources inside `root` (symlinks resolved).
 *  Everything else, network included, is refused. With `onlyFile` (a file
 *  granted on its own) the one `file:` resource allowed is that file. */
export function snapshotRequestAllowed(root: string, url: string, onlyFile?: string): boolean {
  let target: URL;
  try {
    target = new URL(url);
  } catch {
    return false;
  }
  if (/^(?:data|blob|about):$/.test(target.protocol)) return true;
  if (target.protocol !== 'file:') return false;
  let path: string;
  try {
    path = canonical(fileURLToPath(target));
  } catch {
    return false;
  }
  if (onlyFile !== undefined) return path === canonical(onlyFile);
  const rel = relative(canonical(root), path);
  return rel === '' || (!rel.startsWith('..') && !rel.startsWith(sep) && !/^[a-z]:/i.test(rel));
}

/** Whether the capture window, its page at `origin`, may make a request:
 *  inline `data:` / `blob:` / `about:` content and its own origin's, which
 *  serves only what `snapshotRequestAllowed` admits. */
export function snapshotPageRequestAllowed(origin: string, url: string): boolean {
  let target: URL;
  try {
    target = new URL(url);
  } catch {
    return false;
  }
  return /^(?:data|blob|about):$/.test(target.protocol) || target.origin === origin;
}

export interface FileSnapshot {
  /** `data:image/png` (or jpeg) of the rendered file, at most 640 px wide. */
  dataUrl: string;
  mtimeMs: number;
  size: number;
}

export interface SnapshotRenderInput {
  fileUrl: string;
  root: string;
  /** A file granted on its own: only this file may load, not its siblings. */
  onlyFile?: string;
  signal: AbortSignal;
}

export interface FileSnapshotDeps {
  /** The project's confinement check: the absolute path, or a thrown refusal. */
  confine(root: string, rel: string): string;
  render(input: SnapshotRenderInput): Promise<string>;
  timeoutMs?: number;
}

interface SnapshotJob {
  key: string;
  start(): Promise<FileSnapshot>;
  controller: AbortController;
  /** Callers still waiting for the picture. */
  waiting: number;
  result: Promise<FileSnapshot>;
  resolve(snapshot: FileSnapshot): void;
  reject(error: unknown): void;
}

export function createFileSnapshotService({ confine, render, timeoutMs = SNAPSHOT_TIMEOUT_MS }: FileSnapshotDeps) {
  const cache = new Map<string, FileSnapshot>();
  const inflight = new Map<string, SnapshotJob>();
  const queue: SnapshotJob[] = [];
  let running = false;
  let epoch = 0;

  const run = async (
    root: string,
    absolute: string,
    key: string,
    info: { mtimeMs: number; size: number },
    grant: boolean,
    captureEpoch: number,
    controller: AbortController
  ) => {
    const { signal } = controller;
    const stopped = new Promise<never>((_resolve, reject) => {
      signal.addEventListener('abort', () => reject(signal.reason), { once: true });
    });
    const timer = setTimeout(() => controller.abort(new Error('The snapshot took too long to render.')), timeoutMs);
    try {
      const rendering = render({
        fileUrl: pathToFileURL(absolute).href,
        root,
        ...(grant ? { onlyFile: absolute } : {}),
        signal,
      });
      rendering.catch(() => undefined);
      const dataUrl = await Promise.race([rendering, stopped]);
      const snapshot = { dataUrl, mtimeMs: info.mtimeMs, size: info.size };
      if (captureEpoch === epoch) {
        cache.delete(key);
        cache.set(key, snapshot);
        while (cache.size > CACHE_LIMIT) cache.delete(cache.keys().next().value as string);
      }
      return snapshot;
    } finally {
      clearTimeout(timer);
    }
  };

  const forget = (job: SnapshotJob): void => {
    if (inflight.get(job.key) === job) inflight.delete(job.key);
  };

  /** The latest asked goes first: a caller that left without a word (a card scrolled away) never holds up a card on screen. */
  const next = (): void => {
    const job = running ? undefined : queue.pop();
    if (!job) return;
    running = true;
    void job
      .start()
      .then(job.resolve, job.reject)
      .finally(() => {
        running = false;
        forget(job);
        next();
      });
  };

  const abandon = (job: SnapshotJob): void => {
    const at = queue.indexOf(job);
    if (at >= 0) queue.splice(at, 1);
    forget(job);
    job.controller.abort(new Error('Nothing waits for the snapshot any more.'));
  };

  const wait = (job: SnapshotJob, signal?: AbortSignal): Promise<FileSnapshot> => {
    job.waiting += 1;
    if (!signal) return job.result;
    return new Promise((resolveWait, rejectWait) => {
      const leave = () => {
        job.waiting -= 1;
        if (!job.waiting) abandon(job);
        rejectWait(new Error('The snapshot was cancelled.'));
      };
      signal.addEventListener('abort', leave, { once: true });
      void job.result.then(resolveWait, rejectWait).finally(() => signal.removeEventListener('abort', leave));
    });
  };

  return {
    /** `grant`: the file was granted on its own, so `root` is only its parent
     *  folder and the capture may load nothing but the file itself. `signal`
     *  aborts when its caller is gone: a picture no caller waits for is not
     *  drawn, or stops. */
    async capture(root: string, rel: string, grant = false, signal?: AbortSignal): Promise<FileSnapshot> {
      const captureEpoch = epoch;
      const absolute = confine(root, rel);
      if (!snapshotKind(absolute)) throw new Error('This file type has no snapshot.');
      const info = await stat(absolute);
      if (!info.isFile()) throw new Error('The snapshot target is not a file.');
      if (info.size > SNAPSHOT_MAX_FILE_BYTES) throw new Error('This file is too large for a snapshot.');
      signal?.throwIfAborted();
      const key = `${grant ? 'grant' : 'project'}\0${absolute}\0${info.mtimeMs}:${info.size}`;
      const cached = cache.get(key);
      if (cached) return cached;
      const pending = inflight.get(key);
      if (pending) return wait(pending, signal);
      const controller = new AbortController();
      const start = () => run(root, absolute, key, info, grant, captureEpoch, controller);
      const job = { key, start, controller, waiting: 0 } as SnapshotJob;
      job.result = new Promise((resolveJob, rejectJob) => {
        job.resolve = resolveJob;
        job.reject = rejectJob;
      });
      job.result.catch(() => undefined);
      inflight.set(key, job);
      queue.push(job);
      next();
      return wait(job, signal);
    },
    /** Releases cached base64 snapshot data URLs from main's heap. */
    clear(): void {
      epoch += 1;
      cache.clear();
      inflight.clear();
    },
  };
}

/** The app's one service: desktop windows and paired phones share its queue. */
export const fileSnapshots = createFileSnapshotService({ confine: projectEntryPathIn, render: renderFileSnapshot });

/** The `file:` URL a snapshot origin's request `pathname` names under `root`
 *  (null when it does not decode). */
function snapshotFileUrl(root: string, pathname: string): string | null {
  try {
    return pathToFileURL(resolve(root, ...pathname.split('/').slice(1).map(decodeURIComponent))).href;
  } catch {
    return null;
  }
}

/** The production renderer: a hidden, off-screen, sandboxed window on the
 *  shared off-screen in-memory session, at an origin of its own that serves only
 *  the `file:` resources `snapshotRequestAllowed` admits. No preload, no dialogs,
 *  no new windows or navigation, nothing from any other origin. */
export async function renderFileSnapshot({ fileUrl, root, onlyFile, signal }: SnapshotRenderInput): Promise<string> {
  const { net, session } = await import('electron');
  const { BrowserWindow } = await import('./browser-window');
  signal.throwIfAborted();
  const shared = getSharedOffscreenPartition(session, net);
  const rel = relative(root, fileURLToPath(fileUrl));
  if (rel.startsWith('..') || isAbsolute(rel)) throw new Error('The snapshot target is outside its folder.');
  const window = new BrowserWindow({
    show: false,
    width: 1280,
    height: 800,
    webPreferences: {
      session: shared.session,
      offscreen: true,
      nodeIntegration: false,
      contextIsolation: true,
      sandbox: true,
      webSecurity: true,
      disableDialogs: true,
      backgroundThrottling: false,
    },
  });
  const contents = window.webContents;
  tagRendererSurface(window, 'file-snapshot');
  const own = shared.origins.open((url, _request, signal) => {
    const file = snapshotFileUrl(root, url.pathname);
    return file && snapshotRequestAllowed(root, file, onlyFile)
      ? shared.fetch(file, { signal })
      : new Response(null, { status: 404 });
  });
  let onAbort = () => {};
  const aborted = new Promise<never>((_resolve, reject) => {
    onAbort = () => reject(new Error('The snapshot was cancelled.'));
    signal.addEventListener('abort', onAbort, { once: true });
  });
  const unregister = shared.register(contents.id, {
    origin: own.origin,
    admit: (details) => snapshotPageRequestAllowed(own.origin, details.url),
  });
  try {
    const gone = offscreenPageGone(contents);
    contents.setWindowOpenHandler(() => ({ action: 'deny' }));
    contents.on('will-navigate', (event) => event.preventDefault());
    const render = async (): Promise<string> => {
      await window.loadURL(`${own.origin}/${rel.split(sep).map(encodeURIComponent).join('/')}`);
      const settle = () => new Promise((resolveSettle) => setTimeout(resolveSettle, SNAPSHOT_SETTLE_MS));
      const capture = () => contents.capturePage();
      await settle();
      let image = await capture();
      // A page may draw well after its load event; a flat image file is its own content.
      if (snapshotKind(fileUrl) === 'html') {
        const run = (script: string) => contents.executeJavaScript(script);
        const drawn = await captureWithContent(image, capture, run, CONTENT_WAIT_MS, signal);
        if (!drawn) throw new Error('The page rendered nothing.');
        if (drawn !== image) {
          await settle();
          image = await capture();
        }
      }
      const { width } = image.getSize();
      if (width > SNAPSHOT_MAX_WIDTH) image = image.resize({ width: SNAPSHOT_MAX_WIDTH, quality: 'best' });
      if (image.isEmpty()) throw new Error('The page rendered nothing.');
      const png = image.toPNG();
      return png.length <= SNAPSHOT_MAX_RESULT_BYTES
        ? `data:image/png;base64,${png.toString('base64')}`
        : `data:image/jpeg;base64,${image.toJPEG(80).toString('base64')}`;
    };
    const rendering = render();
    rendering.catch(() => undefined);
    return await Promise.race([gone, rendering, aborted]);
  } finally {
    signal.removeEventListener('abort', onAbort);
    unregister();
    if (!window.isDestroyed()) window.destroy();
    await own.release();
  }
}

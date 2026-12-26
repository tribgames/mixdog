import { INLINE_CHART_RENDERED } from '../../shared/visualize-inline-page';
import { getSharedOffscreenPartition, type OffscreenRenderHooks } from '../offscreen-partition';
import { tagRendererSurface } from '../process-memory-diagnostics';
import { IGNORED_REQUEST_ERRORS } from './host-page-observer';
import { isOffscreenOriginUrl } from './offscreen-origins';
import { captureWithContent, PAGE_SETTLE_LIMIT_MS, pauseAbortable, stabilitySample } from './page-content';
import { isResizeObserverDeferral, leasePrefixOf, localizeProblemText } from './page-problems';

/** Viewport width the page lays out at, and the tallest/widest PNG taken. */
const EXPORT_WIDTH = 1280;
const MAX_EXPORT_WIDTH = 4096;
const MAX_EXPORT_HEIGHT = 16384;
export const RENDER_TIMEOUT_MS = 30_000;
/** Time for the page to lay out again after the window took its full size. */
const RESIZE_MS = 300;

/** Whether the export window may make `url`'s request: its lease's own
 *  origin and inline `data:` / `blob:` / `about:` content always; any other
 *  http(s)/ws(s) address only when `allowNetwork`, and never another
 *  off-screen page's origin; no other scheme. */
export function exportRequestAllowed(leaseOrigin: string, url: string, allowNetwork: boolean): boolean {
  let target: URL;
  try {
    target = new URL(url);
  } catch {
    return false;
  }
  if (/^(?:data|blob|about):$/.test(target.protocol)) return true;
  if (!/^(?:https?|wss?):$/.test(target.protocol)) return false;
  if (target.host === new URL(leaseOrigin).host) return true;
  return allowNetwork && !isOffscreenOriginUrl(url);
}

const clamp = (value: number, max: number): number => Math.min(Math.max(Math.ceil(value) || 1, 1), max);

/** Most physical pixels of one PNG: 40 MP is ~160 MB of RGBA. */
export const MAX_EXPORT_PIXELS = 40_000_000;

/** The CSS size a PNG of a page `width`×`height` (CSS px) is taken at, or the
 *  reason it is refused: the cap is on physical pixels (CSS size × scale
 *  factor squared), checked before the window is resized or anything is
 *  captured or encoded. */
export function planPngExport(
  width: number,
  height: number,
  scaleFactor: number
): { ok: true; width: number; height: number } | { ok: false; error: string } {
  const scale = scaleFactor > 0 ? scaleFactor : 1;
  const css = { width: clamp(width, MAX_EXPORT_WIDTH), height: clamp(height, MAX_EXPORT_HEIGHT) };
  const pixels = Math.ceil(css.width * scale) * Math.ceil(css.height * scale);
  if (pixels > MAX_EXPORT_PIXELS || Math.ceil(width) > MAX_EXPORT_WIDTH || Math.ceil(height) > MAX_EXPORT_HEIGHT) {
    return {
      ok: false,
      error: `page too large to export as PNG (${Math.ceil(width)}×${Math.ceil(height)} px at ${scale}× scale, over ${MAX_EXPORT_PIXELS / 1_000_000} megapixels); export as PDF or reduce the page height`,
    };
  }
  return { ok: true, ...css };
}

/** A page-server or off-screen render origin, with or without its lease token
 *  and trailing slash. */
const LOOPBACK_LEASE = /https?:\/\/(?:127\.0\.0\.1|(?:[\da-f]{32}\.)?localhost|\[::1\])(?::\d+)?(?:\/[\w-]{32})?\/?/g;

/** A page problem seen during an export render, as one line: no page-server
 *  URL (host port or lease token, with or without a trailing slash) and no
 *  host path (anything under `roots` is dropped, any other reduced to its
 *  file name) survives in it. */
export function exportProblemLine(kind: string, message: string, line = 0, roots: readonly string[] = []): string {
  const text = localizeProblemText(message, roots)
    .replace(LOOPBACK_LEASE, '')
    .replace(/\s+/g, ' ')
    .trim()
    .slice(0, 300);
  return line > 0 ? `${kind}: ${text} (line ${line})` : `${kind}: ${text}`;
}

/** Filters an off-screen console message into a problem line, or null for
 *  non-problem output (Electron dev advice, benign ResizeObserver deferrals). */
export function exportConsoleProblem(
  level: string,
  message: string,
  lineNumber: number,
  roots: readonly string[] = []
): string | null {
  if (message.startsWith('%cElectron Security Warning')) return null;
  if (isResizeObserverDeferral(message)) return null;
  if (level === 'warning' || level === 'error') return exportProblemLine(level, message, lineNumber, roots);
  return null;
}

/** Headers forwarded from an off-screen page's synthetic origin to the loopback
 *  page server: drop synthetic `origin` (sent by Chromium on CORS-mode font
 *  requests, causing `fetchSession.fetch` to fail with `net::ERR_UNEXPECTED`)
 *  and `host`. */
export function ownOriginProxyHeaders(headers: Headers): Headers {
  const out = new Headers(headers);
  out.delete('origin');
  out.delete('host');
  return out;
}

/** The problem line of a finished or failed subresource request, or null when
 *  it is fine, was one this export blocked itself (`blockedIds`), was cancelled
 *  (`net::ERR_ABORTED`) or is the main page (reported by `did-fail-load`).
 *  Electron's `onCompleted` details carry `error: 'net::OK'` for a request
 *  that finished: that is no error, only its HTTP status can still be one. */
export function failedRequestLine(
  details: { id: number; url: string; resourceType?: string; statusCode?: number; error?: string },
  blockedIds: ReadonlySet<number>,
  roots: readonly string[] = []
): string | null {
  if (blockedIds.has(details.id)) return null;
  const url = details.url.replace(/[?#].*/, '').slice(0, 160);
  if (typeof details.error === 'string' && details.error !== 'net::OK') {
    if (details.resourceType === 'mainFrame' || IGNORED_REQUEST_ERRORS.has(details.error)) return null;
    return exportProblemLine('failed request', `${details.error} ${url}`, 0, roots);
  }
  if (typeof details.statusCode === 'number' && details.statusCode >= 400) {
    return exportProblemLine('failed request', `HTTP ${details.statusCode} ${url}`, 0, roots);
  }
  return null;
}
const MAX_EXPORT_PROBLEMS = 10;

export async function renderPageExport(pageUrl: string, format: 'png' | 'pdf', allowNetwork: boolean): Promise<Buffer> {
  return (await renderPageExportDetailed(pageUrl, format, allowNetwork)).data;
}

/** The export plus what went wrong in the page while it rendered (uncaught
 *  errors and console errors/warnings, blocked requests, failed loads and
 *  subresources). `options.signal` aborts the render and destroys its window;
 *  `options.roots` are host folders kept out of every problem line.
 *  `options.ready` is a script the page answers `true` once it has drawn
 *  (polled after the load), or an error text when it cannot. */
export async function renderPageExportDetailed(
  pageUrl: string,
  format: 'png' | 'pdf',
  allowNetwork: boolean,
  options: { roots?: readonly string[]; signal?: AbortSignal; ready?: string } = {}
): Promise<{ data: Buffer; problems: string[] }> {
  const { screen } = await import('electron');
  return withOffscreenPage(pageUrl, allowNetwork, options, async (window) => {
    const contents = window.webContents;
    if (format === 'pdf') return contents.printToPDF({ printBackground: true, preferCSSPageSize: true });
    // Size the window to the whole page and take what it shows. (Not the
    // DevTools screenshot: it never answers in a window that is not shown.)
    const size = (await contents.executeJavaScript(
      `({ width: Math.max(document.documentElement.scrollWidth, innerWidth), height: Math.max(document.documentElement.scrollHeight, document.body ? document.body.scrollHeight : 0) })`
    )) as { width: number; height: number };
    const plan = planPngExport(size.width, size.height, screen.getDisplayMatching(window.getBounds()).scaleFactor);
    if (!plan.ok) throw new Error(plan.error);
    window.setContentSize(plan.width, plan.height);
    await new Promise((resolve) => setTimeout(resolve, RESIZE_MS));
    return (await contents.capturePage()).toPNG();
  });
}

/** The default size a page is read at off screen (`inspectPageOffscreen`). */
export const OFFSCREEN_VIEWPORT = { width: EXPORT_WIDTH, height: 900 };

/** Reads one visualize page off screen, laid out at `viewport`: the result of
 *  `script` in it (an inspection) plus the problems the page showed while it
 *  loaded. Nothing in the app window is shown or changed. */
export async function inspectPageOffscreen(
  pageUrl: string,
  allowNetwork: boolean,
  script: string,
  options: { viewport?: { width: number; height: number }; roots?: readonly string[]; signal?: AbortSignal } = {}
): Promise<{ data: unknown; problems: string[] }> {
  return withOffscreenPage(
    pageUrl,
    allowNetwork,
    { ...options, size: options.viewport ?? OFFSCREEN_VIEWPORT },
    (window) => window.webContents.executeJavaScript(script)
  );
}

/** Loads one visualize page off screen at `viewport`, hands its window's
 *  script runner to `work` (the `act` steps), then, when `capture` says so for
 *  its result, takes a PNG of what it shows; plus the problems the page showed
 *  meanwhile. */
export async function actPageOffscreen<T>(
  pageUrl: string,
  allowNetwork: boolean,
  work: (exec: (script: string) => Promise<unknown>) => Promise<T>,
  options: {
    viewport: { width: number; height: number };
    roots?: readonly string[];
    capture: (result: T) => boolean;
  }
): Promise<{ data: { result: T; png?: Buffer }; problems: string[] }> {
  return withOffscreenPage(
    pageUrl,
    allowNetwork,
    { ...options, size: options.viewport, navigable: true },
    async (window, _settled, lease) => {
      // A same-document change (`history.pushState`) moves the address without a navigation to refuse.
      const own = () => window.webContents.getURL().startsWith(lease);
      const result = await work(async (script) => {
        if (!own()) throw new Error('the page left the address it was opened at before this step');
        return window.webContents.executeJavaScript(script);
      });
      // No picture of another page; the steps' report stands.
      if (!options.capture(result) || !own()) return { result };
      return { result, png: (await window.webContents.capturePage()).toPNG() };
    }
  );
}

/** A picture is taken once two captures this far apart match… */
export const STABILITY_QUIET_MS = 400;
/** …or as the page looks after this many rounds (~1.2 s): an animation or
 *  endless stream costs at most this many captures. */
export const STABILITY_ROUNDS = 4;

/** In-page helpers both frame checks share: whether an element is visible, whether a frame's sandbox keeps it from
 *  running script, and a document with every open shadow tree under it (a web component's field is as visible as any
 *  other). */
const FRAME_CHECK_HELPERS = `const visible = (el, view) => {
    const box = el.getBoundingClientRect();
    const style = view && view.getComputedStyle ? view.getComputedStyle(el) : getComputedStyle(el);
    return box.width > 0 && box.height > 0 && style.visibility !== 'hidden' && style.display !== 'none' && Number(style.opacity) > 0;
  };
  const isScriptDisabled = (frame) => {
    if (typeof frame.hasAttribute !== 'function' || !frame.hasAttribute('sandbox')) return false;
    if (frame.sandbox && typeof frame.sandbox.contains === 'function') return !frame.sandbox.contains('allow-scripts');
    return !/(?:^|\\s)allow-scripts(?:\\s|$)/i.test(frame.getAttribute('sandbox') || '');
  };
  const scopes = (root) => {
    const out = [root];
    for (const el of root.querySelectorAll('*')) if (el.shadowRoot) out.push(...scopes(el.shadowRoot));
    return out;
  };`;

/** In a page: whether it shows a password field (a sign-in form), which a
 *  card picture must never capture. Walks same-origin iframes (including
 *  `iframe srcdoc`) and statically parses opaque script-less `iframe[srcdoc]`
 *  HTML via `DOMParser` without running scripts in the frame. */
export const VISIBLE_PASSWORD_SCRIPT = `(() => {
  ${FRAME_CHECK_HELPERS}
  const hasStaticSrcdocPassword = (html, depth = 0) => {
    if (depth > 8 || typeof DOMParser !== 'function') return true;
    const parsed = new DOMParser().parseFromString(String(html || ''), 'text/html');
    if (parsed.querySelector('input[type="password"]')) return true;
    for (const nested of parsed.querySelectorAll('iframe')) {
      if (nested.hasAttribute('srcdoc')) {
        if (hasStaticSrcdocPassword(nested.getAttribute('srcdoc'), depth + 1)) return true;
      }
    }
    return false;
  };
  const hasPassword = (doc) => {
    if (!doc || typeof doc.querySelectorAll !== 'function') return false;
    const view = doc.defaultView;
    for (const scope of scopes(doc)) {
      if ([...scope.querySelectorAll('input[type="password"]')].some((input) => visible(input, view))) return true;
      for (const frame of scope.querySelectorAll('iframe')) {
        if (!visible(frame, view)) continue;
        let child = null;
        try {
          child = frame.contentDocument;
        } catch {
          child = null;
        }
        if (child && child !== doc) {
          if (hasPassword(child)) return true;
          continue;
        }
        if (isScriptDisabled(frame) && typeof frame.hasAttribute === 'function' && frame.hasAttribute('srcdoc')) {
          if (hasStaticSrcdocPassword(frame.getAttribute('srcdoc'))) return true;
        }
      }
    }
    return false;
  };
  return hasPassword(document);
})()`;

/** Verifies from a live ancestor frame that every descendant `WebFrameMain`
 *  whose `executeJavaScript` rejected is accounted for by a script-disabled
 *  iframe whose content was completely inspected (hidden, readable
 *  `contentDocument`, or statically parsed `srcdoc` with no password field
 *  and no nested non-`srcdoc` iframe). */
function verifyUnscriptedChildrenScript(counts: {
  failedSrcdoc: number;
  failedOther: number;
  okSrcdoc: number;
  okOther: number;
}): string {
  return `(() => {
    ${FRAME_CHECK_HELPERS}
    let scriptedSrcdoc = 0;
    let scriptedOther = 0;
    let coveredSrcdoc = 0;
    let coveredOther = 0;
    const verifyStaticSrcdoc = (html, depth = 0) => {
      if (depth > 8 || typeof DOMParser !== 'function') return false;
      const parsed = new DOMParser().parseFromString(String(html || ''), 'text/html');
      if (parsed.querySelector('input[type="password"]')) return false;
      for (const nested of parsed.querySelectorAll('iframe')) {
        if (!nested.hasAttribute('srcdoc')) return false;
        coveredSrcdoc += 1;
        if (!verifyStaticSrcdoc(nested.getAttribute('srcdoc'), depth + 1)) return false;
      }
      return true;
    };
    const walk = (doc) => {
      if (!doc || typeof doc.querySelectorAll !== 'function') return false;
      const view = doc.defaultView;
      for (const scope of scopes(doc)) {
        for (const frame of scope.querySelectorAll('iframe')) {
          const isSrcdoc = typeof frame.hasAttribute === 'function' && frame.hasAttribute('srcdoc');
          const disabled = isScriptDisabled(frame);
          let child = null;
          try {
            child = frame.contentDocument;
          } catch {
            child = null;
          }
          if (!disabled) {
            if (isSrcdoc) scriptedSrcdoc += 1;
            else scriptedOther += 1;
            if (child && child !== doc && !walk(child)) return false;
            continue;
          }
          if (!visible(frame, view)) {
            if (isSrcdoc) coveredSrcdoc += 1;
            else coveredOther += 1;
            continue;
          }
          if (child && child !== doc) {
            if (isSrcdoc) coveredSrcdoc += 1;
            else coveredOther += 1;
            if (!walk(child)) return false;
            continue;
          }
          if (isSrcdoc) {
            coveredSrcdoc += 1;
            if (!verifyStaticSrcdoc(frame.getAttribute('srcdoc'))) return false;
            continue;
          }
          return false;
        }
      }
      return true;
    };
    if (!walk(document)) return false;
    return (
      ${counts.failedSrcdoc} <= coveredSrcdoc &&
      ${counts.okSrcdoc} >= scriptedSrcdoc &&
      ${counts.failedOther} <= coveredOther &&
      ${counts.okOther} >= scriptedOther
    );
  })()`;
}

type InspectableFrame = Pick<import('electron').WebFrameMain, 'isDestroyed' | 'executeJavaScript'> & {
  parent?: InspectableFrame | null;
  url?: string;
};

/** The page removed a frame while it was being checked: neither what that frame showed nor what replaced it is known. */
export class FramesChanged extends Error {
  constructor() {
    super('the page replaced a frame while it was being checked');
  }
}

/** How often a frame that has not answered yet is looked at: one removed meanwhile never answers. */
const FRAME_GONE_CHECK_MS = 250;

async function runInFrame(frame: InspectableFrame, script: string): Promise<unknown> {
  let timer: NodeJS.Timeout | undefined;
  const gone = new Promise<never>((_resolve, reject) => {
    timer = setInterval(() => {
      if (frame.isDestroyed()) reject(new FramesChanged());
    }, FRAME_GONE_CHECK_MS);
  });
  try {
    return await Promise.race([frame.executeJavaScript(script), gone]);
  } catch (error) {
    throw frame.isDestroyed() ? new FramesChanged() : error;
  } finally {
    clearInterval(timer);
  }
}

/** Whether any live frame in `frames` shows a visible password field (covers
 *  `iframe srcdoc`, sandboxed iframes, and cross-origin child frames). Fails
 *  closed when a frame cannot be read; script-less sandboxed iframes are
 *  verified from their live ancestor frame via `contentDocument` / static
 *  `srcdoc` parsing without executing script inside the sandboxed frame.
 *  Throws `FramesChanged` when the page removed one meanwhile. */
export async function framesShowPassword(frames: readonly InspectableFrame[]): Promise<boolean> {
  const checkedOk = new Set<InspectableFrame>();
  const failed: InspectableFrame[] = [];
  for (const frame of frames) {
    if (frame.isDestroyed()) continue;
    try {
      if ((await runInFrame(frame, VISIBLE_PASSWORD_SCRIPT)) !== false) return true;
      checkedOk.add(frame);
    } catch (error) {
      if (error instanceof FramesChanged) throw error;
      failed.push(frame);
    }
  }
  if (!failed.length) return false;
  const nearestOkAncestor = (frame: InspectableFrame): InspectableFrame | null => {
    let cursor = frame.parent ?? null;
    const visited = new Set<InspectableFrame>();
    while (cursor && !visited.has(cursor)) {
      visited.add(cursor);
      if (checkedOk.has(cursor)) return cursor;
      cursor = cursor.parent ?? null;
    }
    return null;
  };
  const byAncestor = new Map<
    InspectableFrame,
    { failedSrcdoc: number; failedOther: number; okSrcdoc: number; okOther: number }
  >();
  const bucketOf = (ancestor: InspectableFrame) => {
    let bucket = byAncestor.get(ancestor);
    if (!bucket) {
      bucket = { failedSrcdoc: 0, failedOther: 0, okSrcdoc: 0, okOther: 0 };
      byAncestor.set(ancestor, bucket);
    }
    return bucket;
  };
  for (const frame of failed) {
    const ancestor = nearestOkAncestor(frame);
    if (!ancestor) return true;
    const bucket = bucketOf(ancestor);
    if (frame.url === 'about:srcdoc') bucket.failedSrcdoc += 1;
    else bucket.failedOther += 1;
  }
  for (const frame of checkedOk) {
    const ancestor = nearestOkAncestor(frame);
    if (!ancestor || !byAncestor.has(ancestor)) continue;
    const bucket = bucketOf(ancestor);
    if (frame.url === 'about:srcdoc') bucket.okSrcdoc += 1;
    else bucket.okOther += 1;
  }
  for (const [ancestor, counts] of byAncestor) {
    try {
      if ((await ancestor.executeJavaScript(verifyUnscriptedChildrenScript(counts))) !== true) return true;
    } catch {
      return true;
    }
  }
  return false;
}

/** The size a card picture's page is laid out at (the card's 16:10). */
export const THUMBNAIL_VIEWPORT = { width: EXPORT_WIDTH, height: 800 };

/** Typed outcome of an off-screen card thumbnail render. `blank`: the page has drawn nothing. `offline`: drawn without
 *  the outside network it may use, since that did not answer. */
export type PageThumbnailResult =
  | { refused: false; data: Buffer; stable: boolean; blank?: true; offline?: true }
  | { refused: true };

/** Awaits in-page readiness: document load (or DOMContentLoaded when
 *  `waitForLoad: false`), fonts, readable same-origin child frames
 *  (cross-origin/sandboxed iframes are skipped without waiting), the
 *  chart/custom readiness condition when given, and two animation frames so
 *  the settled page has painted. */
export function pageReadyScript(options: { chart?: boolean; ready?: string; waitForLoad?: boolean } = {}): string {
  const readyExpr =
    options.ready ??
    (options.chart ? `document.documentElement.hasAttribute(${JSON.stringify(INLINE_CHART_RENDERED)})` : null);
  const waitForLoad = options.waitForLoad !== false;
  return `new Promise((resolve, reject) => {
    const waitLoad = (doc) => {
      if (!doc) return Promise.resolve();
      ${
        waitForLoad
          ? `if (doc.readyState === 'complete') return Promise.resolve();
      const view = doc.defaultView;
      if (!view || typeof view.addEventListener !== 'function') return Promise.resolve();
      return new Promise((done) => view.addEventListener('load', done, { once: true }));`
          : `if (doc.readyState !== 'loading') return Promise.resolve();
      if (typeof doc.addEventListener !== 'function') return Promise.resolve();
      return new Promise((done) => doc.addEventListener('DOMContentLoaded', done, { once: true }));`
      }
    };
    const waitDoc = (doc) => {
      if (!doc) return Promise.resolve();
      return waitLoad(doc).then(() => {
        const tasks = [];
        if (doc.fonts && doc.fonts.ready) tasks.push(doc.fonts.ready.catch(() => {}));
        const frames = typeof doc.querySelectorAll === 'function' ? doc.querySelectorAll('iframe') : [];
        for (const frame of frames) {
          let child = null;
          try {
            child = frame.contentDocument;
          } catch {
            continue;
          }
          if (!child) continue;
          if (child.readyState === 'complete') {
            tasks.push(waitDoc(child));
          } else {
            tasks.push(new Promise((done) => {
              const onDone = () => {
                let loaded = null;
                try { loaded = frame.contentDocument; } catch {}
                Promise.resolve(loaded ? waitDoc(loaded) : undefined).then(done, done);
              };
              frame.addEventListener('load', onDone, { once: true });
              frame.addEventListener('error', onDone, { once: true });
            }));
          }
        }
        return Promise.all(tasks);
      });
    };
    const waitReady = () => {
      ${
        readyExpr
          ? `return new Promise((done, fail) => {
              let observer = null;
              const check = () => {
                let state;
                try { state = (${readyExpr}); } catch (error) {
                  if (observer) observer.disconnect();
                  fail(error);
                  return true;
                }
                if (state === true) {
                  if (observer) observer.disconnect();
                  done();
                  return true;
                }
                if (typeof state === 'string') {
                  if (observer) observer.disconnect();
                  fail(new Error(state));
                  return true;
                }
                return false;
              };
              if (check()) return;
              const root = document.documentElement;
              if (root && typeof MutationObserver === 'function') {
                observer = new MutationObserver(() => { check(); });
                observer.observe(root, { attributes: true, childList: true, subtree: true });
              }
            });`
          : 'return Promise.resolve();'
      }
    };
    Promise.all([waitDoc(document), waitReady()]).then(() => {
      requestAnimationFrame(() => requestAnimationFrame(() => resolve(true)));
    }, reject);
  })`;
}

async function offscreenShowsPassword(window: import('electron').BrowserWindow): Promise<boolean> {
  try {
    const frames = window.webContents.mainFrame?.framesInSubtree;
    if (frames?.length) {
      const live = frames.filter((frame) => !frame.isDestroyed());
      return !live.length || (await framesShowPassword(live));
    }
    return (await window.webContents.executeJavaScript(VISIBLE_PASSWORD_SCRIPT)) !== false;
  } catch (error) {
    if (error instanceof FramesChanged) throw error;
    return true;
  }
}

async function settleOffscreenCapture(
  window: import('electron').BrowserWindow,
  options: {
    signal?: AbortSignal;
    checkPassword?: boolean;
    quietMs?: number;
    rounds?: number;
    /** False while the page still has requests under way: two matching captures then prove nothing. */
    idle?: () => boolean;
  } = {}
): Promise<SettledPage> {
  const quietMs = options.quietMs ?? STABILITY_QUIET_MS;
  const rounds = options.rounds ?? STABILITY_ROUNDS;
  const none = { refused: false, image: null, stable: false };
  const refused = { refused: true, image: null, stable: false };
  let image: import('electron').NativeImage | null = null;
  let previous: Buffer | null = null;
  for (let round = 0; round < rounds; round += 1) {
    if (options.signal?.aborted) return none;
    try {
      if (options.checkPassword && (await offscreenShowsPassword(window))) return refused;
      if (options.signal?.aborted) return none;
      const idle = options.idle?.() !== false;
      const taken = await window.webContents.capturePage();
      if (options.signal?.aborted) return none;
      // Check again after the capture: drop the image if a password field appeared mid-capture.
      if (options.checkPassword && (await offscreenShowsPassword(window))) return refused;
      image = taken;
      const sample = stabilitySample(image);
      if (idle && previous?.equals(sample)) return { refused: false, image, stable: true };
      previous = idle ? sample : null;
    } catch (error) {
      // This round proves nothing of the page; the next one looks at its frames as they are then.
      if (!(error instanceof FramesChanged)) throw error;
      previous = null;
    }
    if (round < rounds - 1) await pauseAbortable(quietMs, options.signal);
  }
  // Still moving or still loading after every round: the page as it looks now, marked as such.
  return { refused: false, image, stable: false };
}

/** A card picture's two captures are this far apart: a small first screen, one of several a turn's end takes in a row
 *  within TURN_END_THUMBNAIL_MS. */
const THUMBNAIL_QUIET_MS = 200;

/** A chat card's picture of one page off screen: its first screen at
 *  THUMBNAIL_VIEWPORT as a PNG (never the whole page). Uses pixel-stability
 *  sampling and fails closed (before and after every capture) to a typed
 *  refusal when any frame shows a visible password field or cannot be checked.
 *  A page that never finishes loading is pictured as it stands after
 *  `settleLimitMs`, or without the outside network when that keeps it from
 *  being drawn at all; with `contentWaitMs`, one that has drawn nothing yet is
 *  waited on that long. */
export async function renderPageThumbnail(
  pageUrl: string,
  allowNetwork: boolean,
  options: {
    signal?: AbortSignal;
    ready?: string;
    quietMs?: number;
    settleLimitMs?: number;
    contentWaitMs?: number;
  } = {}
): Promise<PageThumbnailResult> {
  const { settleLimitMs = PAGE_SETTLE_LIMIT_MS, contentWaitMs = 0, ...rest } = options;
  const card = { settleLimitMs, contentWaitMs };
  const read = await withOffscreenPage(
    pageUrl,
    allowNetwork,
    { ...rest, quietMs: options.quietMs ?? THUMBNAIL_QUIET_MS, size: THUMBNAIL_VIEWPORT, card },
    async (_window, settled): Promise<PageThumbnailResult> => {
      if (settled.refused) return { refused: true };
      options.signal?.throwIfAborted();
      if (!settled.image) throw new FramesChanged();
      const data = settled.image.toPNG();
      return { refused: false, data, stable: settled.stable, ...(settled.blank ? { blank: true as const } : {}) };
    }
  ).catch(async (error: unknown) => {
    if (!(error instanceof OutsideStalled)) throw error;
    const alone = await renderPageThumbnail(pageUrl, false, options);
    return { data: alone.refused ? alone : { ...alone, stable: false, offline: true as const } };
  });
  return read.data;
}

/** The page is not parsed yet: an outside script or style that never answers keeps its own content from being drawn. */
class OutsideStalled extends Error {}

interface SettledPage {
  refused: boolean;
  image: import('electron').NativeImage | null;
  stable: boolean;
  blank?: boolean;
}

/** `settled`, or, when it shows nothing, the page once it has drawn something (`blank` when it has not in `waitMs`). */
async function settledWithContent(
  window: import('electron').BrowserWindow,
  settled: SettledPage,
  waitMs: number,
  signal: AbortSignal,
  settle: () => Promise<SettledPage>
): Promise<SettledPage> {
  if (!settled.image) return settled;
  const contents = window.webContents;
  // The frame's own runner: the contents' waits for a load that may never finish.
  const run = (script: string) => (contents.mainFrame ?? contents).executeJavaScript(script);
  const drawn = await captureWithContent(settled.image, () => contents.capturePage(), run, waitMs, signal);
  if (!drawn) return { ...settled, blank: true };
  return drawn === settled.image ? settled : settle();
}

async function withOffscreenPage<T>(
  pageUrl: string,
  allowNetwork: boolean,
  options: {
    roots?: readonly string[];
    signal?: AbortSignal;
    ready?: string;
    size?: { width: number; height: number };
    quietMs?: number;
    /** A card's picture (`renderPageThumbnail`). */
    card?: { settleLimitMs: number; contentWaitMs: number };
    /** The page may navigate within the lease it was loaded from. */
    navigable?: boolean;
  },
  work: (
    window: import('electron').BrowserWindow,
    settled: SettledPage,
    /** The URL prefix of the lease the page was loaded from. */
    lease: string
  ) => Promise<T>
): Promise<{ data: T; problems: string[] }> {
  const roots = options.roots ?? [];
  options.signal?.throwIfAborted();
  const { net, session } = await import('electron');
  const { BrowserWindow } = await import('../browser-window');
  const setup = getSharedOffscreenPartition(session, net);
  const page = new URL(pageUrl);
  const window = new BrowserWindow({
    show: false,
    width: options.size?.width ?? EXPORT_WIDTH,
    height: options.size?.height ?? 900,
    // A requested size is the page's own (no frame taken off it).
    ...(options.size ? { useContentSize: true } : {}),
    webPreferences: {
      session: setup.session,
      sandbox: true,
      contextIsolation: true,
      nodeIntegration: false,
      backgroundThrottling: false,
    },
  });
  const contents = window.webContents;
  tagRendererSurface(window, 'visualize-export');
  const problems: string[] = [];
  const blockedIds = new Set<number>();
  const note = (line: string) => {
    if (problems.length < MAX_EXPORT_PROBLEMS && !problems.includes(line)) problems.push(line);
  };
  const contentsId = contents.id;
  // The page's own origin, its every request answered by the page's server.
  const own = setup.origins.open((url, request) =>
    setup.fetch(`${page.origin}${url.pathname}${url.search}`, {
      method: request.method,
      headers: ownOriginProxyHeaders(request.headers),
      redirect: 'manual',
      // One still unanswered when the render ends would keep its connection.
      signal: renderAbort.signal,
    })
  );
  const { origin } = own;
  let timer: NodeJS.Timeout | undefined;
  let onAbort = () => {};
  let unregister = () => {};
  const renderAbort = new AbortController();
  const linkAbort = () => renderAbort.abort();
  /** The page's requests still under way: a picture taken meanwhile is not the settled page. */
  const open = new Set<number>();
  options.signal?.addEventListener('abort', linkAbort, { once: true });
  try {
    const render: OffscreenRenderHooks = {
      origin,
      admit(details) {
        const allowed = exportRequestAllowed(origin, details.url, allowNetwork);
        if (!allowed) {
          blockedIds.add(details.id);
          note(exportProblemLine('blocked request', details.url.replace(/[?#].*/, '').slice(0, 120), 0, roots));
        } else {
          open.add(details.id);
        }
        return allowed;
      },
      settled(details) {
        open.delete(details.id);
        const line = failedRequestLine(details, blockedIds, roots);
        if (line) note(line);
      },
    };
    unregister = setup.register(contentsId, render);
    contents.setWindowOpenHandler(() => ({ action: 'deny' }));
    const lease = leasePrefixOf(`${origin}${page.pathname}`);
    contents.on('will-navigate', (event, url) => {
      if (!(options.navigable && lease && url.startsWith(lease))) event.preventDefault();
    });
    contents.on('console-message', (event) => {
      const { level, message, lineNumber } = event as unknown as { level: string; message: string; lineNumber: number };
      const problem = exportConsoleProblem(level, message, lineNumber, roots);
      if (problem) note(problem);
    });
    contents.on('did-fail-load', (_event, _code, description, _url, isMainFrame) => {
      if (isMainFrame) note(exportProblemLine('load failed', description, 0, roots));
    });
    // One deadline for the whole render: a step that never settles (the
    // DevTools `Page.captureScreenshot` of a never-shown window does exactly
    // that) must fail the export visibly instead of hanging it.
    const deadline = new Promise<never>((_resolve, reject) => {
      timer = setTimeout(() => {
        linkAbort();
        reject(new Error('the page took too long to render for the export'));
      }, RENDER_TIMEOUT_MS);
      onAbort = () => {
        linkAbort();
        reject(new Error('the export was cancelled'));
      };
      options.signal?.addEventListener('abort', onAbort, { once: true });
    });
    const { card } = options;
    const load = async (): Promise<void> => {
      await window.loadURL(`${origin}${page.pathname}${page.search}${page.hash}`);
      await contents.executeJavaScript(pageReadyScript(options.ready ? { ready: options.ready } : {}));
    };
    const settle = () =>
      settleOffscreenCapture(window, {
        signal: renderAbort.signal,
        checkPassword: card !== undefined,
        quietMs: options.quietMs,
        idle: () => open.size === 0,
      });
    const loadCard = async (limitMs: number): Promise<void> => {
      const loaded = load();
      loaded.catch(() => {});
      const limit = pauseAbortable(limitMs, renderAbort.signal);
      if (await Promise.race([loaded.then(() => true), limit.then(() => false)])) return;
      if (!allowNetwork || renderAbort.signal.aborted) return;
      const parsed = await (contents.mainFrame ?? contents).executeJavaScript("document.readyState !== 'loading'");
      if (parsed !== true) throw new OutsideStalled();
    };
    const draw = async (): Promise<T> => {
      // A page that says itself when it has drawn shows nothing before that.
      if (card && !options.ready) await loadCard(card.settleLimitMs);
      else await load();
      const settled = await settle();
      if (!card) return work(window, settled, lease);
      const { contentWaitMs } = card;
      return work(window, await settledWithContent(window, settled, contentWaitMs, renderAbort.signal, settle), lease);
    };
    const rendering = draw();
    // The window is destroyed when the deadline wins: a late failure of the
    // abandoned render is not an unhandled rejection.
    rendering.catch(() => {});
    return { data: await Promise.race([rendering, deadline]), problems };
  } finally {
    clearTimeout(timer);
    linkAbort();
    options.signal?.removeEventListener('abort', linkAbort);
    options.signal?.removeEventListener('abort', onAbort);
    unregister();
    window.destroy();
    await own.release();
  }
}

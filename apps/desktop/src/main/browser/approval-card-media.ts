/** In-memory page metadata, ask-time snapshot cropping, and upload image
 *  thumbnails for approval, sign-in, and hand-off cards. Never writes to disk
 *  and never captures a page other than the one the request is bound to. */
import { extname } from 'node:path';
import type { NativeImage, WebContents } from 'electron';
import {
  encodeBitmapOffThread,
  encodeBufferOffThread,
  isRealNativeImage,
  looksLikeEncodedImage,
  probeImageSizeOffThread,
} from '../capture-image-worker';
import type { DesktopBrowserPageIdentity } from '../../shared/contract';
import { hasSensitiveSnapshotRisk } from './approval-inspect';
import { redactBrowserText, redactBrowserUrl } from './redaction';

type ImageDecoder = (bytes: Buffer) => NativeImage;

let cachedDecoder: ImageDecoder | null | undefined;
async function defaultDecodeImage(bytes: Buffer): Promise<NativeImage | null> {
  if (cachedDecoder === undefined) {
    try {
      const electron = await import('electron');
      cachedDecoder =
        electron?.nativeImage && typeof electron.nativeImage.createFromBuffer === 'function'
          ? (buf: Buffer) => electron.nativeImage.createFromBuffer(buf)
          : null;
    } catch {
      cachedDecoder = null;
    }
  }
  return cachedDecoder ? cachedDecoder(bytes) : null;
}

export interface ApprovalBox {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface ApprovalViewport {
  width: number;
  height: number;
}

export interface ApprovalSnapshot {
  dataUrl: string;
  width: number;
  height: number;
  targetBox?: ApprovalBox;
}

export interface BoundPageCardContext {
  url?: string;
  pageTitle?: string;
  favicon?: string;
  snapshot?: ApprovalSnapshot;
}

const SNAPSHOT_MAX_WIDTH = 640;
const SNAPSHOT_ASPECT = 16 / 9;
const SNAPSHOT_JPEG_QUALITY = 72;
const SNAPSHOT_TIMEOUT_MS = 1_200;
const MAX_SNAPSHOT_DATA_URL_CHARS = 200 * 1024;
const MAX_FAVICON_DATA_URL_CHARS = 16 * 1024;
const PAGE_TITLE_MAX_CHARS = 200;

const UPLOAD_THUMB_SIZE = 48;
const UPLOAD_THUMB_JPEG_QUALITY = 75;
const UPLOAD_THUMB_MAX_FILE_BYTES = 10 * 1024 * 1024;
export const UPLOAD_THUMB_MAX_FILES = 6;
export const UPLOAD_THUMB_CONCURRENCY = 2;
const UPLOAD_THUMB_TOTAL_BUDGET_MS = 120;
const IMAGE_EXTENSIONS = new Set(['.png', '.jpg', '.jpeg', '.webp', '.gif', '.bmp', '.ico']);

type UploadThumbnailer = (filePath: string, side: number) => NativeImage | Promise<NativeImage>;

let cachedThumbnailer: UploadThumbnailer | null | undefined;
/** The system's own thumbnailer: it decodes off the main thread. Where the platform has none, an upload shows no picture. */
async function systemThumbnailer(): Promise<UploadThumbnailer | null> {
  if (cachedThumbnailer === undefined) {
    try {
      const electron = await import('electron');
      const make = electron?.nativeImage?.createThumbnailFromPath;
      cachedThumbnailer =
        typeof make === 'function'
          ? (filePath, side) => make.call(electron.nativeImage, filePath, { width: side, height: side })
          : null;
    } catch {
      cachedThumbnailer = null;
    }
  }
  return cachedThumbnailer;
}

export function safeDataImageUrl(raw: unknown, maxChars = MAX_FAVICON_DATA_URL_CHARS): string | undefined {
  if (typeof raw !== 'string') return undefined;
  const trimmed = raw.trim();
  if (!trimmed || trimmed.length > maxChars) return undefined;
  if (
    !/^data:image\/(?:png|jpeg|jpg|webp|gif|svg\+xml|x-icon|vnd\.microsoft\.icon);base64,[a-z0-9+/=\s]+$/i.test(trimmed)
  ) {
    return undefined;
  }
  return trimmed;
}

function tryDecodeUrlComponent(value: string): string {
  try {
    return decodeURIComponent(value);
  } catch {
    return value;
  }
}

function canonicalHostPort(rawHost: string): string {
  const trimmed = rawHost.trim();
  if (!trimmed) return '';
  if (/[.:\[\]]/.test(trimmed) || /\P{ASCII}/u.test(trimmed) || trimmed.toLowerCase() === 'localhost') {
    try {
      const parsed = new URL(`http://${trimmed}`);
      const host = parsed.hostname.toLowerCase();
      const port = parsed.port && parsed.port !== '80' && parsed.port !== '443' ? `:${parsed.port}` : '';
      return `${host}${port}`;
    } catch {
      // Fall back to lexical normalization below.
    }
  }
  return trimmed.toLowerCase().replace(/:(?:80|443)$/, '');
}

function stripSchemeAndAuth(raw: string): string {
  const withoutScheme = raw.trim().replace(/^[a-z][a-z0-9+.-]*:\/\//i, '');
  const firstSep = withoutScheme.search(/[/?#]/);
  const authPrefix = firstSep === -1 ? withoutScheme : withoutScheme.slice(0, firstSep);
  const at = authPrefix.indexOf('@');
  return at === -1 ? withoutScheme : withoutScheme.slice(at + 1);
}

function normalizeUrlParts(raw: string): { host: string; head: string; full: string } {
  const withoutScheme = stripSchemeAndAuth(raw);
  const qmIdx = withoutScheme.search(/[?#]/);
  const headPart = qmIdx === -1 ? withoutScheme : withoutScheme.slice(0, qmIdx);
  const restPart = qmIdx === -1 ? '' : withoutScheme.slice(qmIdx);
  const slash = headPart.indexOf('/');
  const rawHost = slash === -1 ? headPart : headPart.slice(0, slash);
  const rawPath = slash === -1 ? '' : headPart.slice(slash);
  const host = canonicalHostPort(rawHost);
  const decodedPath = tryDecodeUrlComponent(rawPath);
  const trimmedPath = decodedPath.replace(/\/+$/, '');
  const head = `${host}${trimmedPath}`;
  const full = restPart ? `${host}${decodedPath}${tryDecodeUrlComponent(restPart)}` : head;
  return { host, head, full };
}

function splitTruncation(raw: string): { left: string; right: string } | null {
  const ellipsis = raw.indexOf('…');
  if (ellipsis !== -1) {
    return { left: raw.slice(0, ellipsis), right: raw.slice(ellipsis + 1) };
  }
  const dots = raw.indexOf('...');
  if (dots !== -1) {
    return { left: raw.slice(0, dots), right: raw.slice(dots + 3) };
  }
  return null;
}

function stripIncompletePercent(value: string): string {
  return value.replace(/%[0-9a-f]?$/i, '');
}

function looksLikeTruncatedUrl(trimmed: string, left: string, right: string): boolean {
  if (/\s/.test(trimmed)) return false;
  if (/^[a-z][a-z0-9+.-]*:\/\/\S+/i.test(left)) return true;
  const noAuth = stripSchemeAndAuth(left);
  const sep = noAuth.search(/[/?#]/);
  if (sep <= 0) return false;
  const rawHost = noAuth.slice(0, sep);
  const hostLooksReal =
    rawHost.includes('.') || rawHost.includes(':') || rawHost.toLowerCase() === 'localhost' || rawHost.startsWith('[');
  if (!hostLooksReal) return false;
  return /[?&#=]/.test(left) || /[?&#=]/.test(right) || trimmed.length >= 64;
}

/** True when `title` is just the page's own URL (what Electron's `getTitle()`
 *  returns when a page has no `<title>`, with or without scheme/query/fragment,
 *  including Unicode vs. punycode IDN hosts and middle-/end-truncated URLs). */
export function titleIsPageUrl(title: string, pageUrl?: string): boolean {
  const trimmed = title.trim();
  if (!trimmed) return false;
  const stripWww = (s: string) => s.replace(/^www\./i, '');
  const urlParts = pageUrl?.trim() ? normalizeUrlParts(pageUrl) : null;
  if (urlParts?.head) {
    const titleParts = normalizeUrlParts(trimmed);
    if (
      titleParts.head &&
      (titleParts.head === urlParts.head || stripWww(titleParts.head) === stripWww(urlParts.head))
    ) {
      return true;
    }
  }
  const split = splitTruncation(trimmed);
  if (split) {
    const leftClean = stripIncompletePercent(split.left);
    if (leftClean && urlParts?.head) {
      const leftParts = normalizeUrlParts(leftClean);
      const hasQueryOrHash = leftClean.includes('?') || leftClean.includes('#');
      const longEnough =
        leftParts.full.length >= 8 || (Boolean(leftParts.host) && stripWww(leftParts.host) === stripWww(urlParts.host));
      const prefixMatches =
        longEnough &&
        (urlParts.full.startsWith(leftParts.full) ||
          stripWww(urlParts.full).startsWith(stripWww(leftParts.full)) ||
          (!hasQueryOrHash &&
            (urlParts.head.startsWith(leftParts.head) ||
              stripWww(urlParts.head).startsWith(stripWww(leftParts.head)))));
      if (prefixMatches) {
        if (!split.right || !/\s/.test(trimmed)) return true;
        if (urlParts.full.endsWith(tryDecodeUrlComponent(split.right))) return true;
      }
    }
    if (looksLikeTruncatedUrl(trimmed, split.left, split.right)) {
      return true;
    }
  }
  return false;
}

export function cleanPageTitle(raw: unknown, pageUrl?: string): string | undefined {
  if (typeof raw !== 'string') return undefined;
  const collapsed = raw.replace(/\s+/g, ' ').trim();
  if (!collapsed || titleIsPageUrl(collapsed, pageUrl)) return undefined;
  const trimmed = redactBrowserText(collapsed).trim();
  if (!trimmed || titleIsPageUrl(trimmed, pageUrl)) return undefined;
  const chars = Array.from(trimmed);
  return chars.length <= PAGE_TITLE_MAX_CHARS ? trimmed : `${chars.slice(0, PAGE_TITLE_MAX_CHARS - 1).join('')}…`;
}

/** Pure geometry for cropping a viewport screenshot to 16:9 around an optional
 *  target box (always clamped inside `[0..imgWidth, 0..imgHeight]`), scaling
 *  down to at most `SNAPSHOT_MAX_WIDTH`, and mapping the target box into the
 *  final image coordinates. */
export function computeApprovalCrop(
  imageSize: { width: number; height: number },
  targetRect?: ApprovalBox,
  viewport?: ApprovalViewport
): {
  crop: ApprovalBox;
  outWidth: number;
  outHeight: number;
  targetBox?: ApprovalBox;
} | null {
  const imgW = Math.round(imageSize.width);
  const imgH = Math.round(imageSize.height);
  if (imgW < 2 || imgH < 2) return null;

  let scaledTarget: ApprovalBox | undefined;
  if (
    targetRect &&
    targetRect.width > 0 &&
    targetRect.height > 0 &&
    Number.isFinite(targetRect.x) &&
    Number.isFinite(targetRect.y)
  ) {
    const scaleX = viewport && viewport.width > 0 ? imgW / viewport.width : 1;
    const scaleY = viewport && viewport.height > 0 ? imgH / viewport.height : scaleX;
    const tx1 = Math.max(0, Math.min(imgW, Math.round(targetRect.x * scaleX)));
    const ty1 = Math.max(0, Math.min(imgH, Math.round(targetRect.y * scaleY)));
    const tx2 = Math.max(tx1, Math.min(imgW, Math.round((targetRect.x + targetRect.width) * scaleX)));
    const ty2 = Math.max(ty1, Math.min(imgH, Math.round((targetRect.y + targetRect.height) * scaleY)));
    if (tx2 > tx1 && ty2 > ty1) {
      scaledTarget = { x: tx1, y: ty1, width: tx2 - tx1, height: ty2 - ty1 };
    }
  }

  let cropW = imgW;
  let cropH = imgH;
  if (imgW / imgH > SNAPSHOT_ASPECT) {
    cropW = Math.max(1, Math.min(imgW, Math.round(imgH * SNAPSHOT_ASPECT)));
  } else {
    cropH = Math.max(1, Math.min(imgH, Math.round(imgW / SNAPSHOT_ASPECT)));
  }

  let cropX = 0;
  let cropY = 0;
  if (scaledTarget) {
    const centerX = scaledTarget.x + scaledTarget.width / 2;
    const centerY = scaledTarget.y + scaledTarget.height / 2;
    cropX = Math.max(0, Math.min(imgW - cropW, Math.round(centerX - cropW / 2)));
    cropY = Math.max(0, Math.min(imgH - cropH, Math.round(centerY - cropH / 2)));
  }

  const downscale = cropW > SNAPSHOT_MAX_WIDTH ? SNAPSHOT_MAX_WIDTH / cropW : 1;
  const outWidth = Math.max(1, Math.round(cropW * downscale));
  const outHeight = Math.max(1, Math.round(cropH * downscale));

  let mappedBox: ApprovalBox | undefined;
  if (scaledTarget) {
    const bx1 = Math.max(0, Math.min(outWidth, Math.round((scaledTarget.x - cropX) * downscale)));
    const by1 = Math.max(0, Math.min(outHeight, Math.round((scaledTarget.y - cropY) * downscale)));
    const bx2 = Math.max(
      bx1,
      Math.min(outWidth, Math.round((scaledTarget.x + scaledTarget.width - cropX) * downscale))
    );
    const by2 = Math.max(
      by1,
      Math.min(outHeight, Math.round((scaledTarget.y + scaledTarget.height - cropY) * downscale))
    );
    if (bx2 > bx1 && by2 > by1) {
      mappedBox = { x: bx1, y: by1, width: bx2 - bx1, height: by2 - by1 };
    }
  }

  return {
    crop: { x: cropX, y: cropY, width: cropW, height: cropH },
    outWidth,
    outHeight,
    ...(mappedBox ? { targetBox: mappedBox } : {}),
  };
}

/** Crops and scales a viewport image to a compact JPEG data URL for an approval card. */
function cropApprovalSnapshot(
  image: NativeImage,
  targetRect?: ApprovalBox,
  viewport?: ApprovalViewport
): ApprovalSnapshot | null {
  if (!image || image.isEmpty()) return null;
  const plan = computeApprovalCrop(image.getSize(), targetRect, viewport);
  if (!plan) return null;
  const cropped = image.crop(plan.crop).resize({ width: plan.outWidth, height: plan.outHeight, quality: 'good' });
  if (cropped.isEmpty()) return null;
  const dataUrl = `data:image/jpeg;base64,${cropped.toJPEG(SNAPSHOT_JPEG_QUALITY).toString('base64')}`;
  if (dataUrl.length > MAX_SNAPSHOT_DATA_URL_CHARS) return null;
  return {
    dataUrl,
    width: plan.outWidth,
    height: plan.outHeight,
    ...(plan.targetBox ? { targetBox: plan.targetBox } : {}),
  };
}

function originOf(url: string): string {
  try {
    const parsed = new URL(url);
    return parsed.protocol === 'http:' || parsed.protocol === 'https:' ? parsed.origin : '';
  } catch {
    return '';
  }
}

/** Reads page title, favicon, and an ask-time snapshot of `guest` alone.
 *  Respects visual privacy (via `screenshots.capture`) and discards the
 *  snapshot if the page navigated or changed document mid-capture. Any
 *  failure leaves that slot empty instead of failing or delaying the ask. */
export async function captureBoundPageCardContext(options: {
  guest: WebContents;
  background?: boolean;
  expectedUrl?: string;
  expectedDocumentId?: string;
  currentDocumentId?: () => string;
  pageIdentity?: { lookup(url: string): DesktopBrowserPageIdentity | null };
  captureScreenshot?: (
    guest: WebContents,
    background: boolean,
    opts: { format: 'jpeg'; quality: number; fullPage: false },
    signal?: AbortSignal
  ) => Promise<{ bytes: Buffer }>;
  /** Evaluates a page-world expression across every frame of `guest` (top +
   *  child frames) to withhold snapshots when any frame holds a populated
   *  sensitive field or cannot be read. */
  evaluateFrames?: (expression: string, signal?: AbortSignal) => Promise<unknown[]>;
  payment?: boolean;
  targetRect?: ApprovalBox;
  viewport?: ApprovalViewport;
  decodeImage?: ImageDecoder;
  signal?: AbortSignal;
  timeoutMs?: number;
}): Promise<BoundPageCardContext> {
  const { guest } = options;
  if (!guest || guest.isDestroyed()) return {};
  const liveUrl = guest.getURL();
  if (options.expectedUrl) {
    const expectedOrigin = originOf(options.expectedUrl);
    if (!expectedOrigin || originOf(liveUrl) !== expectedOrigin) return {};
  }
  const identity = options.pageIdentity?.lookup(liveUrl) ?? null;
  const pageTitle = cleanPageTitle(guest.getTitle(), liveUrl) ?? cleanPageTitle(identity?.title, liveUrl);
  const favicon = safeDataImageUrl(identity?.favicon);
  const url = originOf(liveUrl) ? redactBrowserUrl(liveUrl) : undefined;
  const result: BoundPageCardContext = {
    ...(url ? { url } : {}),
    ...(pageTitle ? { pageTitle } : {}),
    ...(favicon ? { favicon } : {}),
  };
  if (!options.captureScreenshot || options.signal?.aborted) return result;
  if (
    options.expectedDocumentId &&
    options.currentDocumentId &&
    options.currentDocumentId() !== options.expectedDocumentId
  ) {
    return result;
  }

  const controller = new AbortController();
  const onAbort = () => controller.abort(options.signal?.reason);
  options.signal?.addEventListener('abort', onAbort, { once: true });
  const timer = setTimeout(
    () => controller.abort(new Error('approval snapshot timed out')),
    options.timeoutMs ?? SNAPSHOT_TIMEOUT_MS
  );
  try {
    if (options.evaluateFrames) {
      const unsafe = await hasSensitiveSnapshotRisk(options.evaluateFrames, {
        payment: options.payment === true,
        signal: controller.signal,
      });
      if (unsafe) return result;
    }
    const shot = await options.captureScreenshot(
      guest,
      options.background === true,
      { format: 'jpeg', quality: 75, fullPage: false },
      controller.signal
    );
    if (guest.isDestroyed()) return result;
    if (guest.getURL() !== liveUrl) return result;
    if (
      options.expectedDocumentId &&
      options.currentDocumentId &&
      options.currentDocumentId() !== options.expectedDocumentId
    ) {
      return result;
    }
    let snapshot: ApprovalSnapshot | null = null;
    if (!options.decodeImage && looksLikeEncodedImage(shot.bytes)) {
      const imageSize = await probeImageSizeOffThread(shot.bytes, controller.signal);
      const plan = imageSize ? computeApprovalCrop(imageSize, options.targetRect, options.viewport) : null;
      if (plan) {
        const encoded = await encodeBufferOffThread({
          bytes: shot.bytes,
          crop: plan.crop,
          resize: { width: plan.outWidth, height: plan.outHeight, kernel: 'cubic' },
          format: 'jpeg',
          quality: SNAPSHOT_JPEG_QUALITY,
          signal: controller.signal,
        });
        if (encoded) {
          const dataUrl = `data:image/jpeg;base64,${encoded.bytes.toString('base64')}`;
          if (dataUrl.length <= MAX_SNAPSHOT_DATA_URL_CHARS) {
            snapshot = {
              dataUrl,
              width: plan.outWidth,
              height: plan.outHeight,
              ...(plan.targetBox ? { targetBox: plan.targetBox } : {}),
            };
          }
        }
      }
    } else {
      const image = options.decodeImage ? options.decodeImage(shot.bytes) : await defaultDecodeImage(shot.bytes);
      snapshot = image ? cropApprovalSnapshot(image, options.targetRect, options.viewport) : null;
    }
    if (snapshot) result.snapshot = snapshot;
  } catch {
    // Visual privacy refusal, timeout, or capture failure leaves the preview slot empty.
  } finally {
    clearTimeout(timer);
    options.signal?.removeEventListener('abort', onAbort);
  }
  return result;
}

/** A small in-memory JPEG thumbnail data URL for an image upload file, decoded by
 *  the system's thumbnailer. Returns undefined for non-images, oversized files,
 *  unreadable files, and on a platform without a thumbnailer. */
export async function createUploadImageThumbnail(
  filePath: string,
  size: number,
  thumbnailer?: UploadThumbnailer
): Promise<string | undefined> {
  if (!filePath || size <= 0 || size > UPLOAD_THUMB_MAX_FILE_BYTES) return undefined;
  if (!IMAGE_EXTENSIONS.has(extname(filePath).toLowerCase())) return undefined;
  try {
    const make = thumbnailer ?? (await systemThumbnailer());
    if (!make) return undefined;
    const image = await make(filePath, UPLOAD_THUMB_SIZE);
    if (!image || image.isEmpty()) return undefined;
    const { width, height } = image.getSize();
    if (width < 1 || height < 1) return undefined;
    const side = Math.min(width, height);
    const x = Math.floor((width - side) / 2);
    const y = Math.floor((height - side) / 2);
    let dataUrl: string;
    if (typeof image.toBitmap === 'function') {
      const encoded = await encodeBitmapOffThread({
        bitmap: image.toBitmap(),
        width,
        height,
        crop: { x, y, width: side, height: side },
        resize: { width: UPLOAD_THUMB_SIZE, height: UPLOAD_THUMB_SIZE, kernel: 'cubic' },
        format: 'jpeg',
        quality: UPLOAD_THUMB_JPEG_QUALITY,
        transfer: isRealNativeImage(image),
      });
      if (!encoded) return undefined;
      dataUrl = `data:image/jpeg;base64,${encoded.bytes.toString('base64')}`;
    } else {
      const thumb = image
        .crop({ x, y, width: side, height: side })
        .resize({ width: UPLOAD_THUMB_SIZE, height: UPLOAD_THUMB_SIZE, quality: 'good' });
      if (thumb.isEmpty()) return undefined;
      dataUrl = `data:image/jpeg;base64,${thumb.toJPEG(UPLOAD_THUMB_JPEG_QUALITY).toString('base64')}`;
    }
    return dataUrl.length <= MAX_FAVICON_DATA_URL_CHARS ? dataUrl : undefined;
  } catch {
    return undefined;
  }
}

/** Decodes up to `maxFiles` upload image thumbnails off the main thread with
 *  bounded concurrency and a strict total deadline. When the budget elapses or
 *  `signal` aborts, returns immediately so the ask is never delayed; any late
 *  thumbnail leaves the no-data slot (`undefined`). */
export async function createUploadImageThumbnails(
  files: ReadonlyArray<{ path: string; size: number }>,
  options: {
    budgetMs?: number;
    maxFiles?: number;
    concurrency?: number;
    signal?: AbortSignal;
    createThumbnail?: (path: string, size: number) => Promise<string | undefined>;
  } = {}
): Promise<Array<string | undefined>> {
  const results: Array<string | undefined> = new Array(files.length).fill(undefined);
  if (!files.length || options.signal?.aborted) return results;
  const budgetMs = Math.max(0, options.budgetMs ?? UPLOAD_THUMB_TOTAL_BUDGET_MS);
  const maxFiles = Math.max(0, options.maxFiles ?? UPLOAD_THUMB_MAX_FILES);
  const concurrency = Math.max(1, options.concurrency ?? UPLOAD_THUMB_CONCURRENCY);
  const make = options.createThumbnail ?? ((filePath, size) => createUploadImageThumbnail(filePath, size));

  const eligibleIndices: number[] = [];
  for (let i = 0; i < files.length && eligibleIndices.length < maxFiles; i++) {
    const { path, size } = files[i];
    if (path && size > 0 && size <= UPLOAD_THUMB_MAX_FILE_BYTES && IMAGE_EXTENSIONS.has(extname(path).toLowerCase())) {
      eligibleIndices.push(i);
    }
  }
  if (!eligibleIndices.length) return results;

  let settled = false;
  let nextSlot = 0;
  const runWorkers = async () => {
    const worker = async () => {
      while (!settled && !options.signal?.aborted) {
        const slot = nextSlot++;
        if (slot >= eligibleIndices.length) return;
        const index = eligibleIndices[slot];
        const file = files[index];
        const thumb = await make(file.path, file.size).catch(() => undefined);
        if (!settled && !options.signal?.aborted && thumb) {
          results[index] = thumb;
        }
      }
    };
    await Promise.all(Array.from({ length: Math.min(concurrency, eligibleIndices.length) }, worker));
  };

  let timer: ReturnType<typeof setTimeout> | undefined;
  let resolveAbort: (() => void) | undefined;
  const onAbort = () => {
    settled = true;
    resolveAbort?.();
  };
  options.signal?.addEventListener('abort', onAbort, { once: true });
  try {
    const racers: Array<Promise<void>> = [
      runWorkers(),
      new Promise<void>((resolve) => {
        timer = setTimeout(() => {
          settled = true;
          resolve();
        }, budgetMs);
      }),
    ];
    if (options.signal) {
      racers.push(
        new Promise<void>((resolve) => {
          resolveAbort = resolve;
          if (options.signal?.aborted) resolve();
        })
      );
    }
    await Promise.race(racers);
  } finally {
    settled = true;
    clearTimeout(timer);
    options.signal?.removeEventListener('abort', onAbort);
  }
  return results;
}

import type { RecordValue } from './desktop-types';
import { TEXT_HEAD_BYTES, textEncodingOf } from './file-content';
import { asRecord } from './text-format';
import {
  MAX_COMPOSER_ATTACHMENTS,
  MAX_IMAGE_FILE_BYTES,
  MAX_INLINE_FILE_BASE64_TOTAL,
  MAX_INLINE_FILE_BYTES,
  MAX_INLINE_IMAGE_BASE64_TOTAL,
  MAX_INLINE_TEXT_TOTAL,
  MAX_MEDIA_FILE_BYTES,
  MAX_OFFICE_FILE_BYTES,
  MAX_PDF_FILE_BYTES,
  attachmentDataLength,
  attachmentUnread,
  isFileKind,
  type ComposerAttachment,
} from './composer-support';
import { t } from './i18n';
import { uiNumber } from './ui-format';
import { createRemoteByteBudget } from './remote-file-range';
import { isRemoteBrowserRenderer, isRemoteHostRenderer } from './remote-ui-projection';
import { learnedRelayUplinkBinaryBytes } from './remote-shim-payload-limit';
import { claimedMediaFormat, mediaMimeType, type MediaFormat } from '../shared/media-formats';
import {
  MAX_PROMPT_FILE_BYTES,
  MAX_PROMPT_IMAGE_BASE64_LENGTH,
  OFFICE_MIME_BY_EXTENSION,
  canonicalDocumentMimeType,
  PDF_MIME_TYPE,
  PROMPT_IMAGE_MIME_PATTERN,
} from '../shared/prompt-limits';

// Matches the runtime's vision ceiling: standard models downscale anything
// past 1568px on the longest edge, so attaching more pixels than that only
// inflates the upload and the context estimate.
const WEB_IMAGE_MAX_WIDTH = 1_568;
const WEB_IMAGE_MAX_HEIGHT = 1_568;
const WEB_IMAGE_TARGET_BYTES = 3_750_000;
// Above this, re-encoding a lossless PNG pays for itself several times over.
const WEB_IMAGE_PNG_REENCODE_BYTES = 300_000;
export const SUPPORTED_IMAGE_TYPES = PROMPT_IMAGE_MIME_PATTERN;
export const IMAGE_MIME_BY_EXTENSION: Readonly<Record<string, string>> = {
  png: 'image/png',
  jpg: 'image/jpeg',
  jpeg: 'image/jpeg',
  gif: 'image/gif',
  webp: 'image/webp',
};
const LEGACY_OFFICE_MIME_TYPES = ['doc', 'xls', 'ppt'].map((extension) => OFFICE_MIME_BY_EXTENSION[extension]);
const HWP3_SIGNATURE = new TextEncoder().encode('HWP Document File');
const SUPPORTED_IMAGE_PATH = /\.(?:png|jpe?g|gif|webp)$/i;
const TEXT_LIKE_MIME = /^application\/(?:json|ld\+json|toml|x-toml|yaml|x-yaml|xml)$/;
const TEXT_LIKE_EXTENSION =
  /\.(?:md|mdx|txt|json|jsonl|ya?ml|toml|xml|csv|tsv|[cm]?[jt]sx?|py|rb|rs|go|java|kt|swift|cs|cpp|cc|c|h|hh|hpp|sh|zsh|ps1|bat|cmd|sql|css|scss|sass|html|htm|vue|svelte|log|env|ini|conf|cfg|gql|graphql)$/i;

export function isSupportedComposerImagePath(path: string): boolean {
  return SUPPORTED_IMAGE_PATH.test(String(path || '').trim());
}

export function fileExtension(name: string): string {
  const match = /\.([^./\\]+)$/.exec(String(name || '').trim());
  return match ? match[1].toLowerCase() : '';
}

/** Office MIME type for a name with an Office or Hangul extension, else ''. */
export function officeMimeForName(name: string): string {
  return OFFICE_MIME_BY_EXTENSION[fileExtension(name)] || '';
}

/** True when the bytes start with the `%PDF-` signature. */
function bytesHavePdfHeader(bytes: Uint8Array): boolean {
  return (
    bytes.length >= 5 &&
    bytes[0] === 0x25 &&
    bytes[1] === 0x50 &&
    bytes[2] === 0x44 &&
    bytes[3] === 0x46 &&
    bytes[4] === 0x2d
  );
}

/** True when the file starts with the `%PDF-` signature. */
export async function hasPdfHeader(file: Blob): Promise<boolean> {
  return bytesHavePdfHeader(new Uint8Array(await file.slice(0, 5).arrayBuffer()));
}

/** Office files are ZIP packages, or OLE containers (the legacy formats, and a password-protected file of any). A
 *  `.doc`, `.xls` or `.ppt` may also be the RTF, HTML or text other programs export under that name, which the runtime
 *  converts like the real one. A `.hwp` of Hangul 3.x has no container and starts with its own signature. */
function bytesAreOffice(bytes: Uint8Array, mimeType: string): boolean {
  if (bytes[0] === 0x50 && bytes[1] === 0x4b) return true;
  if (bytes[0] === 0xd0 && bytes[1] === 0xcf && bytes[2] === 0x11 && bytes[3] === 0xe0) return true;
  if (mimeType === OFFICE_MIME_BY_EXTENSION.hwp) return HWP3_SIGNATURE.every((byte, index) => bytes[index] === byte);
  return LEGACY_OFFICE_MIME_TYPES.includes(mimeType) && textEncodingOf(bytes.subarray(0, TEXT_HEAD_BYTES)) !== '';
}

async function readBytes(file: Blob, displayName: string): Promise<Uint8Array<ArrayBuffer>> {
  try {
    return new Uint8Array(await file.arrayBuffer());
  } catch {
    throw new UnreadableComposerFileError(t('{{name}}: could not read file.', { name: displayName }));
  }
}

function bytesToBase64(bytes: Uint8Array): string {
  const native = (bytes as Uint8Array & { toBase64?: () => string }).toBase64;
  if (typeof native === 'function') return native.call(bytes);
  // 24 KiB is a multiple of 3 bytes, so intermediate chunks carry no `=` padding.
  const chunkSize = 0x6000;
  let out = '';
  for (let offset = 0; offset < bytes.length; offset += chunkSize) {
    const slice = bytes.subarray(offset, offset + chunkSize);
    out += btoa(String.fromCharCode(...slice));
  }
  return out;
}

/** Rejection that must not fall back to inserting the file's path. */
export class RejectedComposerFileError extends Error {}

export class UnsupportedComposerFileError extends Error {}

/** A file of a type the composer attaches, over that type's size limit: it can still go by its path. */
export class OversizedComposerFileError extends Error {}

/** A file whose bytes this device could not read. */
export class UnreadableComposerFileError extends Error {}

// Prompt JSON, the encrypted envelope and the rest of the turn share the frame.
const REMOTE_FRAME_RESERVE_BYTES = 8 * 1024;

/** Largest raw attachment (bytes) one relay frame can carry as base64, or null
 *  when there is no learned ceiling to enforce. */
export function remoteAttachmentLimitBytes(binaryCeiling: number | null): number | null {
  if (binaryCeiling === null) return null;
  return Math.max(0, Math.floor(((binaryCeiling - REMOTE_FRAME_RESERVE_BYTES) * 3) / 4));
}

/** Empty when `rawBytes` fits the relay's learned uplink ceiling (or this is
 *  not a remote session), else the message shown at attach time. */
export function remoteAttachmentSizeError(
  name: string,
  rawBytes: number,
  binaryCeiling: number | null = isRemoteHostRenderer() ? learnedRelayUplinkBinaryBytes() : null
): string {
  const limit = remoteAttachmentLimitBytes(binaryCeiling);
  if (limit === null || rawBytes <= limit) return '';
  const mb = (value: number) => `${(value / (1024 * 1024)).toFixed(value >= 1024 * 1024 ? 1 : 2)} MB`;
  return t("{{name}}: {{size}} is over this remote connection's {{limit}} limit per attachment.", {
    name,
    size: mb(rawBytes),
    limit: mb(limit),
  });
}

/** Why `attachment` cannot join `currentAttachments` ('' when it can), and whether the reason is its size: a file that is
 *  only too large can still go by its path. */
export function attachmentPolicy(
  currentAttachments: ComposerAttachment[],
  attachment: ComposerAttachment
): { error: string; oversized: boolean } {
  const refused = (error: string, oversized: boolean) => ({ error, oversized });
  const dataLength = attachmentDataLength(attachment);
  const remoteError = remoteAttachmentSizeError(
    attachment.name,
    attachment.kind !== 'text'
      ? Math.ceil((dataLength * 3) / 4)
      : attachmentUnread(attachment)
        ? dataLength
        : new TextEncoder().encode(attachment.data).length
  );
  if (remoteError) return refused(remoteError, true);
  if (currentAttachments.length >= MAX_COMPOSER_ATTACHMENTS) {
    return refused(t('Attach up to {{count}} items at a time.', { count: MAX_COMPOSER_ATTACHMENTS }), false);
  }
  const dataTotal = (matches: (item: ComposerAttachment) => boolean) =>
    [...currentAttachments, attachment].reduce(
      (sum, item) => sum + (matches(item) ? attachmentDataLength(item) : 0),
      0
    );
  if (dataTotal((item) => item.kind === 'text') > MAX_INLINE_TEXT_TOTAL) {
    return refused(t('Inline text attachments are too large together. Keep the total under 850 KB.'), true);
  }
  if (attachment.kind === 'image' && dataLength > MAX_PROMPT_IMAGE_BASE64_LENGTH) {
    return refused(t('{{name}}: use PNG, JPEG, GIF, or WebP under 12 MB.', { name: attachment.name }), true);
  }
  if (dataTotal((item) => item.kind === 'image') > MAX_INLINE_IMAGE_BASE64_TOTAL) {
    return refused(t('Attached images are too large together. Remove one or use smaller files.'), true);
  }
  if (dataTotal((item) => isFileKind(item.kind)) > MAX_INLINE_FILE_BASE64_TOTAL) {
    return refused(
      t('Attached PDFs, Office files, audio and video are too large together. Keep the total under 20 MB.'),
      true
    );
  }
  return refused('', false);
}

/** Empty when the attachment fits the per-turn budget, else the user message. */
export function attachmentPolicyError(
  currentAttachments: ComposerAttachment[],
  attachment: ComposerAttachment
): string {
  return attachmentPolicy(currentAttachments, attachment).error;
}

export async function base64Payload(file: Blob, failure: string): Promise<string> {
  const dataUrl = await new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => reject(new UnreadableComposerFileError(failure));
    reader.onload = () => resolve(String(reader.result || ''));
    reader.readAsDataURL(file);
  });
  return dataUrl.slice(dataUrl.indexOf(',') + 1);
}

function imageMetadataText(
  displayName: string,
  originalWidth: number,
  originalHeight: number,
  displayWidth: number,
  displayHeight: number
): string {
  const resized = originalWidth !== displayWidth || originalHeight !== displayHeight;
  const parts = [`source: ${displayName}`, `${originalWidth}x${originalHeight}`];
  if (resized) {
    const scale = originalWidth / displayWidth;
    parts.push(
      `displayed at ${displayWidth}x${displayHeight}. Multiply coordinates by ${scale.toFixed(2)} to map to the original image.`
    );
  } else {
    parts.push(`displayed at ${displayWidth}x${displayHeight}`);
  }
  return `[Image: ${parts.join(', ')}]`;
}

function canvasBlob(canvas: HTMLCanvasElement, mimeType: string, quality?: number): Promise<Blob> {
  return new Promise((resolve, reject) => {
    canvas.toBlob((blob) => (blob ? resolve(blob) : reject(new Error(t('Image encoding failed.')))), mimeType, quality);
  });
}

function decodeImageElement(objectUrl: string, displayName: string): Promise<HTMLImageElement> {
  return new Promise<HTMLImageElement>((resolve, reject) => {
    const element = new Image();
    element.onerror = () => reject(new Error(t('{{name}}: could not decode image.', { name: displayName })));
    element.onload = () => resolve(element);
    element.src = objectUrl;
  });
}

async function reencodedImage(
  image: HTMLImageElement,
  file: File,
  displayName: string,
  displayWidth: number,
  displayHeight: number
): Promise<Blob> {
  const canvas = document.createElement('canvas');
  canvas.width = displayWidth;
  canvas.height = displayHeight;
  const context = canvas.getContext('2d');
  if (!context) throw new Error(t('{{name}}: image resize is unavailable.', { name: displayName }));
  context.drawImage(image, 0, 0, displayWidth, displayHeight);
  let payload = await canvasBlob(canvas, 'image/webp', 0.85);
  if (payload.type !== 'image/webp') {
    const fallbackType = /^image\/jpe?g$/i.test(file.type) ? 'image/jpeg' : 'image/png';
    payload = await canvasBlob(canvas, fallbackType, fallbackType === 'image/png' ? undefined : 0.85);
  }
  if (payload.size > WEB_IMAGE_TARGET_BYTES && payload.type !== 'image/jpeg') {
    payload = await canvasBlob(canvas, 'image/jpeg', 0.82);
  }
  return payload;
}

/** `onResize` runs once the picture is known to need a smaller copy, before that copy is encoded. */
async function browserResizedImage(
  file: File,
  displayName: string,
  onResize: () => void
): Promise<{
  data: string;
  mimeType: string;
  metadataText: string;
}> {
  const objectUrl = URL.createObjectURL(file);
  try {
    const image = await decodeImageElement(objectUrl, displayName);
    const originalWidth = image.naturalWidth;
    const originalHeight = image.naturalHeight;
    if (!originalWidth || !originalHeight)
      throw new Error(t('{{name}}: image dimensions are invalid.', { name: displayName }));
    const scale = Math.min(1, WEB_IMAGE_MAX_WIDTH / originalWidth, WEB_IMAGE_MAX_HEIGHT / originalHeight);
    const displayWidth = Math.max(1, Math.floor(originalWidth * scale));
    const displayHeight = Math.max(1, Math.floor(originalHeight * scale));
    const oversizedLossless = /^image\/png$/i.test(file.type) && file.size > WEB_IMAGE_PNG_REENCODE_BYTES;
    const needsResize = scale < 1 || file.size > WEB_IMAGE_TARGET_BYTES || oversizedLossless;
    if (needsResize) onResize();
    const payload: Blob = needsResize
      ? await reencodedImage(image, file, displayName, displayWidth, displayHeight)
      : file;
    return {
      data: await base64Payload(payload, t('{{name}}: could not read image.', { name: displayName })),
      mimeType: payload.type || file.type,
      metadataText: imageMetadataText(displayName, originalWidth, originalHeight, displayWidth, displayHeight),
    };
  } finally {
    URL.revokeObjectURL(objectUrl);
  }
}

const isStoredRef = (value: unknown): value is string => typeof value === 'string' && /^[a-f0-9]{64}$/.test(value);

type PendingOriginalResult = {
  originalRef?: string;
  originalMimeType?: string;
  error?: string;
};

const reportedOriginalErrors = new WeakSet<Promise<unknown>>();
const pendingRemovalListeners = new WeakMap<Promise<unknown>, Set<() => void>>();
const pendingPageCountCancels = new WeakMap<Promise<number>, () => void>();

/** Claims the one-time error report for a failed `pendingOriginal` upload so
 *  neither the composer chip watcher nor an in-flight send drops or duplicates it. */
export function claimOriginalUploadError(pending: Promise<unknown>): boolean {
  if (reportedOriginalErrors.has(pending)) return false;
  reportedOriginalErrors.add(pending);
  return true;
}

/** Wakes any in-flight `send()` awaiting `pending` when its chip is removed. */
export function notifyPendingAttachmentRemoved(pending: Promise<unknown>): void {
  const listeners = pendingRemovalListeners.get(pending);
  if (!listeners) return;
  pendingRemovalListeners.delete(pending);
  for (const listener of listeners) listener();
}

/** Stops an in-flight PDF page count when its chip is explicitly removed or
 *  rejected before attaching (never called when a chip is parked on tab switch). */
export function cancelPendingPageCount(pending: Promise<number>): void {
  const cancel = pendingPageCountCancels.get(pending);
  if (!cancel) return;
  pendingPageCountCancels.delete(pending);
  cancel();
}

/** Awaits `pending` only while its attachment remains in the composer; resolves
 *  with `{ removed: true }` immediately if the chip is removed first. */
export function awaitWhileAttached<T>(
  pending: Promise<T>,
  isAttached: () => boolean
): Promise<{ removed: true } | { removed: false; value: T }> {
  if (!isAttached()) return Promise.resolve({ removed: true });
  return new Promise((resolve) => {
    let done = false;
    let listeners = pendingRemovalListeners.get(pending);
    if (!listeners) {
      listeners = new Set();
      pendingRemovalListeners.set(pending, listeners);
    }
    const onRemoved = () => {
      if (done) return;
      done = true;
      listeners?.delete(onRemoved);
      resolve({ removed: true });
    };
    listeners.add(onRemoved);
    void pending.then((value) => {
      if (done) return;
      done = true;
      listeners?.delete(onRemoved);
      resolve(isAttached() ? { removed: false, value } : { removed: true });
    });
  });
}

/** The originals in memory at once: one of the largest size. A file waits on the device's own storage until its turn, since on
 *  its way it takes several times its size (base64, the call's copy, the bytes). */
const originalsHeld = createRemoteByteBudget(MAX_IMAGE_FILE_BYTES);

/** Hands the picked file's own bytes to the engine once, so the PC copy of a
 *  resized attachment is the original. An original past the relay's learned
 *  ceiling is skipped silently (the resized chip stays); an upload failure
 *  returns its message instead of being dropped silently. */
async function stageOriginalImage(file: File, displayName: string): Promise<PendingOriginalResult> {
  if (remoteAttachmentSizeError(displayName, file.size)) return {};
  const invoke = window.mixdogDesktop?.invokeCapability;
  if (typeof invoke !== 'function') return {};
  const unreadable = t('{{name}}: could not read image.', { name: displayName });
  const release = await originalsHeld.acquire(file.size);
  try {
    const result = await invoke<RecordValue>({
      capability: 'stageAttachmentOriginal',
      args: [{ data: await base64Payload(file, unreadable), mimeType: file.type }],
    });
    const ref = asRecord(result?.value)?.originalRef;
    return isStoredRef(ref) ? { originalRef: ref, originalMimeType: file.type } : {};
  } catch (reason) {
    const message = reason instanceof Error ? reason.message : String(reason);
    return { error: message === unreadable ? message : `${displayName}: ${message}` };
  } finally {
    release();
  }
}

const originalFiles = new WeakMap<Promise<unknown>, File>();

/** `stageOriginalImage` of `file` as a chip carries it (`pendingOriginal`). */
export function pendingOriginalOf(
  file: File,
  displayName = composerFileDisplayName(file)
): Promise<PendingOriginalResult> {
  const pending = stageOriginalImage(file, displayName);
  originalFiles.set(pending, file);
  return pending;
}

/** The picked file a chip's `pendingOriginal` still uploads. */
export const originalFileOf = (pending: Promise<unknown>): File | undefined => originalFiles.get(pending);

async function resizedImage(
  data: string,
  mimeType: string,
  displayName: string
): Promise<{
  data: string;
  mimeType: string;
  metadataText: string;
  originalRef?: string;
}> {
  const invokeResize = window.mixdogDesktop?.invokeCapability;
  if (typeof invokeResize !== 'function') return { data, mimeType, metadataText: '' };
  try {
    const result = await invokeResize<RecordValue>({
      capability: 'resizeImage',
      args: [{ data, mimeType, filename: displayName }],
    });
    const value = asRecord(result?.value);
    if (typeof value?.data === 'string' && value.data) {
      return {
        data: value.data,
        mimeType: String(value.mimeType || mimeType),
        metadataText: String(value.metadataText || ''),
        // The engine kept the picked bytes while it resized; nothing crossed twice.
        ...(isStoredRef(value.originalRef) ? { originalRef: value.originalRef } : {}),
      };
    }
  } catch (reason) {
    const message = reason instanceof Error ? reason.message : String(reason);
    if (!/does not support|capability is unavailable/i.test(message)) {
      throw new Error(`${displayName}: ${message}`);
    }
  }
  return { data, mimeType, metadataText: '' };
}

type AttachmentInput = {
  file: File;
  id: number;
  displayName: string;
  cancelled: () => boolean;
};

function assertImage(mimeType: string, size: number, displayName: string): void {
  const unsupported = t('{{name}}: use PNG, JPEG, GIF, or WebP under 12 MB.', { name: displayName });
  if (!SUPPORTED_IMAGE_TYPES.test(mimeType)) throw new UnsupportedComposerFileError(unsupported);
  if (size > MAX_IMAGE_FILE_BYTES) throw new OversizedComposerFileError(unsupported);
}

async function imageAttachment({
  file,
  id,
  displayName,
  cancelled,
}: AttachmentInput): Promise<ComposerAttachment | null> {
  assertImage(file.type, file.size, displayName);
  let settledStaging: PendingOriginalResult | undefined;
  let staging: Promise<PendingOriginalResult> | undefined;
  let image: Awaited<ReturnType<typeof resizedImage>>;
  if (isRemoteBrowserRenderer()) {
    // Browser-selected files and keyboard/clipboard screenshots already live in
    // this process. Resize them here, so the model's copy is the small one (only
    // that payload is judged, attachmentPolicyError); the original uploads beside
    // this resize and settles into the chip (or before send). A picture sent as
    // it is has no other original.
    image = await browserResizedImage(file, displayName, () => {
      staging = stageOriginalImage(file, displayName).then((result) => {
        settledStaging = result;
        return result;
      });
    });
  } else {
    const raw = await base64Payload(file, t('{{name}}: could not read image.', { name: displayName }));
    if (cancelled()) return null;
    image = await resizedImage(raw, file.type, displayName);
    if (!cancelled() && !image.originalRef && image.data !== raw) staging = pendingOriginalOf(file, displayName);
  }
  if (cancelled()) return null;
  // A resized copy goes to the model; the picked bytes are kept for the PC file
  // (the desktop engine already did that while resizing). A payload that is the
  // file itself needs no second copy.
  // A still-pending upload rides on the chip instead of blocking it.
  let originalFields: Pick<ComposerAttachment, 'originalRef' | 'originalMimeType' | 'pendingOriginal'> = {};
  if (image.originalRef) {
    originalFields = { originalRef: image.originalRef, originalMimeType: file.type };
  } else if (staging) {
    if (settledStaging) {
      if (settledStaging.originalRef) {
        originalFields = {
          originalRef: settledStaging.originalRef,
          originalMimeType: settledStaging.originalMimeType ?? file.type,
        };
      } else if (settledStaging.error) {
        originalFields = { pendingOriginal: Promise.resolve(settledStaging) };
      }
    } else {
      originalFields = { pendingOriginal: staging };
    }
  }
  return {
    ...originalFields,
    id,
    name: displayName,
    kind: 'image',
    mimeType: image.mimeType,
    data: image.data,
    ...(image.metadataText ? { metadataText: image.metadataText } : {}),
    // Chip-only: images carry no bracket token, the thumbnail chip is their
    // sole representation in the draft.
    token: '',
  };
}

type FilePartType = Extract<ClassifiedComposerFile, { kind: 'pdf' | 'office' | 'media' }>;

function assertFilePartSize({ kind }: FilePartType, size: number, name: string): void {
  if (kind === 'pdf' && size > MAX_PDF_FILE_BYTES) {
    throw new OversizedComposerFileError(t('{{name}}: PDFs must be under 20 MB.', { name }));
  }
  if (kind === 'office' && size > MAX_OFFICE_FILE_BYTES) {
    throw new OversizedComposerFileError(t('{{name}}: Office files must be under 20 MB.', { name }));
  }
  if (kind === 'media' && size > MAX_MEDIA_FILE_BYTES) {
    throw new OversizedComposerFileError(t('{{name}}: audio and video files must be under 20 MB.', { name }));
  }
}

/** Refuses a PDF or Office file whose first bytes are something else. */
function assertFilePartContent(type: FilePartType, bytes: Uint8Array, name: string): void {
  if (type.kind === 'pdf' && !bytesHavePdfHeader(bytes)) {
    throw new RejectedComposerFileError(t('{{name}}: this file is not a valid PDF.', { name }));
  }
  if (type.kind === 'office' && !bytesAreOffice(bytes, type.mimeType)) {
    throw new RejectedComposerFileError(t('{{name}}: this file is not a valid Office file.', { name }));
  }
}

/** PDF, Office, audio and video files travel whole, as a `file` part. */
async function filePartAttachment(
  { file, id, displayName, cancelled }: AttachmentInput,
  type: FilePartType
): Promise<ComposerAttachment | null> {
  assertFilePartSize(type, file.size, displayName);
  const remoteSize = remoteAttachmentSizeError(displayName, file.size);
  if (remoteSize) throw new RejectedComposerFileError(remoteSize);
  const bytes = await readBytes(file, displayName);
  if (cancelled()) return null;
  assertFilePartContent(type, bytes, displayName);
  const data = bytesToBase64(bytes);
  if (type.kind !== 'pdf') {
    return {
      id,
      name: displayName,
      kind: type.kind,
      mimeType: type.kind === 'media' ? mediaMimeType(type.format, bytes) : type.mimeType,
      data,
      token: `[File #${id}: ${displayName}]`,
      chipOnly: true,
    };
  }
  return {
    id,
    name: displayName,
    kind: 'pdf',
    mimeType: PDF_MIME_TYPE,
    data,
    token: `[PDF #${id}: ${displayName}]`,
    chipOnly: true,
    pendingPageCount: pendingPageCountOf(bytes),
  };
}

/** Owned by the chip rather than the ingestion batch: parking the chip on a tab or session switch lets the count finish so
 *  the notice still appears. */
export function pendingPageCountOf(bytes: Uint8Array): Promise<number> {
  let chipCancelled = false;
  const pendingPageCount = pdfPageCountAsync(bytes, { cancelled: () => chipCancelled });
  pendingPageCountCancels.set(pendingPageCount, () => {
    chipCancelled = true;
  });
  return pendingPageCount;
}

const PDF_PAGE_SCAN_CHUNK_BYTES = 256 * 1024;
const PDF_TOKEN_RE = />|\/Type\s*\/Pages\b|\/Count\s+(\d+)|\/Type\s*\/Page(?![a-zA-Z])/g;
// Matches any suffix of a chunk that could still grow into or alter a token across the chunk boundary.
const PDF_TRAILING_TOKEN_RE =
  /\/(?:Type\s*\/(?:Pages|Page|Pag|Pa|P|)|Type\s*|Typ|Ty|T|Count\s+\d*|Count|Coun|Cou|Co|C|)$/;

function bytesToLatin1(bytes: Uint8Array): string {
  let text = '';
  for (let offset = 0; offset < bytes.length; offset += 0x8000) {
    text += String.fromCharCode(...bytes.subarray(offset, offset + 0x8000));
  }
  return text;
}

type PdfScanState = {
  mode: 'none' | 'sawPages' | 'sawCount';
  pendingCount: number;
  treeCount: number;
  pageObjects: number;
};

function scanPdfText(text: string, state: PdfScanState): void {
  for (const match of text.matchAll(PDF_TOKEN_RE)) {
    const token = match[0];
    if (token === '>') {
      state.mode = 'none';
    } else if (match[1] !== undefined) {
      const count = Number(match[1]) || 0;
      if (state.mode === 'sawPages') {
        state.treeCount = Math.max(state.treeCount, count);
        state.mode = 'none';
      } else if (state.mode === 'none') {
        state.mode = 'sawCount';
        state.pendingCount = count;
      }
    } else if (token.endsWith('s')) {
      if (state.mode === 'sawCount') {
        state.treeCount = Math.max(state.treeCount, state.pendingCount);
        state.mode = 'none';
      } else if (state.mode === 'none') {
        state.mode = 'sawPages';
      }
    } else {
      state.pageObjects += 1;
    }
  }
}

/** Counts a PDF's pages chunk by chunk, each cut before a suffix a token could still straddle; it yields before every
 *  read, where an async caller pauses, and returns the count. */
function* scanPdfChunks(bytes: Uint8Array): Generator<void, number, void> {
  const state: PdfScanState = { mode: 'none', pendingCount: 0, treeCount: 0, pageObjects: 0 };
  let offset = 0;
  while (offset < bytes.length) {
    yield;
    let end = Math.min(bytes.length, offset + PDF_PAGE_SCAN_CHUNK_BYTES);
    let text = bytesToLatin1(bytes.subarray(offset, end));
    if (end < bytes.length) {
      const trailing = PDF_TRAILING_TOKEN_RE.exec(text);
      if (trailing) {
        if (trailing.index > 0) {
          end = offset + trailing.index;
          text = text.slice(0, trailing.index);
        } else {
          while (end < bytes.length) {
            yield;
            const nextEnd = Math.min(bytes.length, end + PDF_PAGE_SCAN_CHUNK_BYTES);
            text += bytesToLatin1(bytes.subarray(end, nextEnd));
            end = nextEnd;
            if (end === bytes.length) break;
            const extended = PDF_TRAILING_TOKEN_RE.exec(text);
            if (!extended) break;
            if (extended.index > 0) {
              end = offset + extended.index;
              text = text.slice(0, extended.index);
              break;
            }
          }
        }
      }
    }
    scanPdfText(text, state);
    offset = end;
  }
  return state.treeCount > 0 ? state.treeCount : state.pageObjects;
}

/**
 * A PDF's page count as its page tree states it: the largest `/Count` of a
 * `/Type /Pages` node (the root's is the total), else the number of
 * `/Type /Page` objects. 0 when neither is visible — a PDF that keeps its page
 * tree in compressed object streams; the runtime counts it exactly at intake.
 */
export function pdfPageCount(bytes: Uint8Array): number {
  const steps = scanPdfChunks(bytes);
  let step = steps.next();
  while (!step.done) step = steps.next();
  return step.value;
}

const nextMacrotask = (): Promise<void> => new Promise((resolve) => setTimeout(resolve, 0));

/** Async, chunked `pdfPageCount`: yields before scanning and between chunks so
 *  neither the PDF chip nor the UI thread blocks on large documents. Uses the
 *  exact streaming token state machine across chunk boundaries, so its result
 *  always matches `pdfPageCount` regardless of `/Kids` length. */
export async function pdfPageCountAsync(
  bytes: Uint8Array,
  options: { cancelled?: () => boolean; yieldSlice?: () => Promise<void> } = {}
): Promise<number> {
  const { cancelled = () => false, yieldSlice = nextMacrotask } = options;
  const steps = scanPdfChunks(bytes);
  let step = steps.next();
  while (!step.done) {
    await yieldSlice();
    if (cancelled()) return 0;
    step = steps.next();
  }
  return step.value;
}

// Matches the runtime: a page reaches a native PDF reader as one image of at
// most this many tokens, plus the text it carries.
const PDF_PAGE_IMAGE_TOKENS = 1_568;
// Above this, the notice explains that the files stay on this computer and
// the model reads the pages it needs.
const ATTACHMENT_NOTICE_TOKENS = 60_000;

/**
 * The notice shown before sending when the attached PDFs are large enough
 * that they may go by reference (page count and a token estimate), else ''.
 */
export function attachmentContextNotice(attachments: ComposerAttachment[]): string {
  const pdfs = attachments.filter((item) => item.kind === 'pdf');
  const pages = pdfs.reduce((sum, item) => sum + (item.pageCount || 0), 0);
  const tokens = pages * PDF_PAGE_IMAGE_TOKENS;
  if (tokens < ATTACHMENT_NOTICE_TOKENS) return '';
  return t(
    'The attached PDFs total about {{pages}} pages (~{{tokens}} tokens). If that is too much for the model, they stay on this computer and the model reads only the pages it needs.',
    { pages: uiNumber(pages), tokens: uiNumber(tokens) }
  );
}

/** How `file` decodes as text, or '' for a file of another kind (an archive, a program); throws when a file named as text
 *  starts with something else. */
async function textEncoding(file: File, displayName: string, mimeKind: string) {
  const encoding = textEncodingOf(await readBytes(file.slice(0, TEXT_HEAD_BYTES), displayName));
  if (encoding) return encoding;
  const namedText =
    mimeKind.startsWith('text/') ||
    TEXT_LIKE_MIME.test(mimeKind) ||
    mimeKind.endsWith('+json') ||
    mimeKind.endsWith('+xml') ||
    TEXT_LIKE_EXTENSION.test(displayName);
  if (namedText) {
    throw new RejectedComposerFileError(
      t("{{name}}: this file's contents are not text, so it can't be attached.", { name: displayName })
    );
  }
  return '';
}

function assertFileSize(size: number, displayName: string): void {
  if (size > MAX_PROMPT_FILE_BYTES) {
    throw new OversizedComposerFileError(t('{{name}}: files must be under 20 MB.', { name: displayName }));
  }
}

/** The type a text file travels under as a file part: one that says it is text. */
const textMimeType = (mimeType: string): string => (mimeType.startsWith('text/') ? mimeType : 'text/plain');

/** A text file, or one of a type the composer does not know. Either travels whole, as a `file` part, when it is no text to
 *  send inline: the core keeps it on disk and names that copy to the model. */
async function textAttachment(
  { file, id, displayName, cancelled }: AttachmentInput,
  mimeKind: string
): Promise<ComposerAttachment | null> {
  const encoding = await textEncoding(file, displayName, mimeKind);
  assertFileSize(file.size, displayName);
  const remoteSize = remoteAttachmentSizeError(displayName, file.size);
  if (remoteSize) throw new RejectedComposerFileError(remoteSize);
  const bytes = await readBytes(file, displayName);
  if (cancelled()) return null;
  const token = `[File #${id}: ${displayName}]`;
  const whole = { id, name: displayName, kind: 'office', token, chipOnly: true } as const;
  if (!encoding) return { ...whole, mimeType: file.type || 'application/octet-stream', data: bytesToBase64(bytes) };
  const mimeType = !file.type || file.type === 'application/octet-stream' ? 'text/plain' : file.type;
  if (file.size > MAX_INLINE_FILE_BYTES) {
    return { ...whole, mimeType: textMimeType(mimeType), data: bytesToBase64(bytes) };
  }
  const text = new TextDecoder(encoding).decode(bytes);
  if (text.length > MAX_INLINE_FILE_BYTES) {
    throw new OversizedComposerFileError(
      t('{{name}}: inline text is too large after decoding.', { name: displayName })
    );
  }
  return {
    id,
    name: displayName,
    kind: 'text',
    mimeType,
    data: text,
    token,
    source: 'file',
    chipOnly: true,
  };
}

type ClassifiedComposerFile =
  | { kind: 'image'; mimeType: string; inferredType: boolean }
  | { kind: 'pdf' }
  | { kind: 'office'; mimeType: string }
  | { kind: 'media'; format: MediaFormat }
  | { kind: 'text'; mimeKind: string };

function classifyComposerFile(file: File, displayName: string): ClassifiedComposerFile {
  const reportedType = (file.type || '').split(';', 1)[0].trim().toLowerCase();
  const imageType = IMAGE_MIME_BY_EXTENSION[fileExtension(displayName)];
  if (imageType && (!reportedType || reportedType === 'application/octet-stream')) {
    return { kind: 'image', mimeType: imageType, inferredType: true };
  }
  if (file.type.startsWith('image/')) {
    return { kind: 'image', mimeType: file.type, inferredType: false };
  }
  if (reportedType === PDF_MIME_TYPE || /\.pdf$/i.test(displayName)) return { kind: 'pdf' };
  const officeMime = officeMimeForName(displayName) || canonicalDocumentMimeType(reportedType);
  if (officeMime) return { kind: 'office', mimeType: officeMime };
  const format = claimedMediaFormat(displayName, reportedType);
  if (format) return { kind: 'media', format };
  return { kind: 'text', mimeKind: reportedType };
}

const composerFileDisplayName = (file: File): string =>
  file.name || (file.type.startsWith('image/') ? 'Pasted image' : 'Pasted file');

function assertNotEmpty(file: File, displayName: string): void {
  if (file.size === 0) {
    throw new RejectedComposerFileError(t('{{name}}: the file is empty.', { name: displayName }));
  }
}

/** Upper bound on how much of a combined per-turn budget `file` can consume
 *  once read, or null when it is certain to be rejected on its own. Used so
 *  concurrent ingestion reserves combined budgets in user selection order. */
export function maxAttachmentReservation(
  file: File
): { kind: ComposerAttachment['kind']; maxDataLength: number } | null {
  if (file.size === 0) return null;
  const classified = classifyComposerFile(file, composerFileDisplayName(file));
  if (classified.kind === 'image') {
    if (!SUPPORTED_IMAGE_TYPES.test(classified.mimeType) || file.size > MAX_IMAGE_FILE_BYTES) return null;
    return { kind: 'image', maxDataLength: MAX_PROMPT_IMAGE_BASE64_LENGTH };
  }
  if (classified.kind === 'text' && file.size <= MAX_INLINE_FILE_BYTES) {
    return { kind: 'text', maxDataLength: file.size };
  }
  const limits = {
    pdf: MAX_PDF_FILE_BYTES,
    office: MAX_OFFICE_FILE_BYTES,
    media: MAX_MEDIA_FILE_BYTES,
    text: MAX_PROMPT_FILE_BYTES,
  };
  if (file.size > limits[classified.kind]) return null;
  return {
    kind: classified.kind === 'text' ? 'office' : classified.kind,
    maxDataLength: Math.min(Math.ceil(file.size / 3) * 4, MAX_INLINE_FILE_BASE64_TOTAL),
  };
}

/** Convert one dropped/pasted file into an attachment, rejecting anything the
 *  engine cannot inline. Returns null when `cancelled` turns true mid-read —
 *  the caller must stop ingesting the remaining files then. */
export async function attachmentFromFile(
  file: File,
  options: {
    id: number;
    cancelled?: () => boolean;
  }
): Promise<ComposerAttachment | null> {
  const { id, cancelled = () => false } = options;
  const displayName = composerFileDisplayName(file);
  const input: AttachmentInput = { file, id, displayName, cancelled };
  assertNotEmpty(file, displayName);
  // Windows often reports an empty or octet-stream type; the extension then
  // decides the image type (PDF and Office are already decided by name).
  const classified = classifyComposerFile(file, displayName);
  if (classified.kind === 'image') {
    return imageAttachment(
      classified.inferredType ? { ...input, file: new File([file], displayName, { type: classified.mimeType }) } : input
    );
  }
  if (classified.kind === 'text') return textAttachment(input, classified.mimeKind);
  return filePartAttachment(input, classified);
}

/** Refuses, by its type, size and first bytes, a file `attachmentFromFile` would refuse: a server window asks before it
 *  uploads the file. */
export async function assertAttachable(file: File): Promise<void> {
  const displayName = composerFileDisplayName(file);
  assertNotEmpty(file, displayName);
  const classified = classifyComposerFile(file, displayName);
  if (classified.kind === 'image') assertImage(classified.mimeType, file.size, displayName);
  else if (classified.kind === 'text') {
    await textEncoding(file, displayName, classified.mimeKind);
    assertFileSize(file.size, displayName);
  } else {
    assertFilePartSize(classified, file.size, displayName);
    assertFilePartContent(classified, await readBytes(file.slice(0, TEXT_HEAD_BYTES), displayName), displayName);
  }
}

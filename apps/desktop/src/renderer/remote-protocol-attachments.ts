import { requiredProjectRecoveryRequest } from '../shared/project-recovery';
import { requiredString } from '../shared/remote-arguments';
import { joinPages, rpc } from './remote-protocol-files';
import type { PhoneProtocolAdapter, PhoneProtocolHost } from './remote-shim-protocol';

/** `LOCAL_PATH_CONCURRENCY` and `LOCAL_PATH_TIMEOUT_MS` (remote-methods.ts:646-647): paths are described a few at a time, each with its
 *  own deadline, so a path on a stalled network share fails alone. */
const LOCAL_PATH_CONCURRENCY = 4;
const LOCAL_PATH_TIMEOUT_MS = 15_000;

function withPathDeadline<T>(operation: Promise<T>, path: string): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const deadline = new Promise<never>((_resolve, reject) => {
    timer = globalThis.setTimeout(
      () => reject(new Error(`Timed out after ${LOCAL_PATH_TIMEOUT_MS / 1000}s reading ${path}.`)),
      LOCAL_PATH_TIMEOUT_MS
    );
  });
  return Promise.race([operation, deadline]).finally(() => globalThis.clearTimeout(timer));
}

/** `absoluteLocalPath`'s type check (local-files.ts); the core checks the rest of the path. */
function localPath(path: unknown): string {
  if (typeof path !== 'string') throw new TypeError('path must be a string.');
  return path;
}

/** Each path as the PC describes it (`transfer/grant/mint`: owned by the deepest registered project that holds it, else named by a
 *  one-file grant of this device); the page's second argument (a conversation) narrows nothing, as in Node. */
async function resolveLocalPaths(host: PhoneProtocolHost, paths: unknown): Promise<unknown[]> {
  if (!Array.isArray(paths) || paths.length === 0 || paths.length > 100) throw new TypeError('paths are invalid.');
  const rows = new Array<unknown>(paths.length);
  let next = 0;
  const worker = async (): Promise<void> => {
    while (next < paths.length) {
      const index = next++;
      rows[index] = await withPathDeadline(
        rpc(host, 'transfer/grant/mint', { path: localPath(paths[index]) }),
        String(paths[index])
      );
    }
  };
  await Promise.all(Array.from({ length: Math.min(LOCAL_PATH_CONCURRENCY, paths.length) }, worker));
  return rows;
}

/** `ATTACHMENT_REF_PATTERN`, `REMOTE_ORIGINAL_MAX_BYTES` (attachment-thumbnail.ts): the stored image a thumbnail falls back to. */
const ATTACHMENT_REF = /^[a-f0-9]{64}$/;
const THUMBNAIL_MAX_BYTES = 2 * 1024 * 1024;
/** Raw bytes per page of a blob: a multiple of 3, so the pages' base64 joins into the file's, and 256 Ki characters on the wire. */
const PAGE_BYTES = 196_608;
/** Raw bytes per range of a local or stored file: a multiple of 3 (the pages' base64 joins), ~1.33 MiB on the wire, as a preview range. */
const LOCAL_PAGE_BYTES = 1_048_575;

/** A page's bytes as a binary string: its base64 decoded, or the raw bytes a binary-record session carried. */
function binaryText(page: string | Uint8Array): string {
  if (typeof page === 'string') return atob(page);
  let text = '';
  for (let at = 0; at < page.length; at += 0x8000) text += String.fromCharCode(...page.subarray(at, at + 0x8000));
  return text;
}

/** `sniffImageMime` (attachment-thumbnail.ts:21-36) over the bytes as a binary string. */
function imageMime(bytes: string): string | null {
  if (bytes.startsWith('\x89PNG\r\n\x1a\n')) return 'image/png';
  if (bytes.startsWith('\xff\xd8\xff')) return 'image/jpeg';
  if (bytes.startsWith('GIF87a') || bytes.startsWith('GIF89a')) return 'image/gif';
  if (bytes.length >= 12 && bytes.startsWith('RIFF') && bytes.slice(8, 12) === 'WEBP') return 'image/webp';
  return null;
}

/** The PC no longer has the stored file, or not whole. */
const storedFileGone = (error: unknown): boolean => {
  const reason = (error as { detail?: { data?: { reason?: unknown } } } | null)?.detail?.data?.reason;
  return reason === 'blobNotFound' || reason === 'blobCorrupt';
};

/** The PC answered the call with an error; any other failure (a lost link, no answer in time) says nothing of the PC. */
const refusedByPc = (error: unknown): boolean =>
  (error as { detail?: { kind?: unknown } } | null)?.detail?.kind === 'rpc';

/** The thumbnail of `ref` as a data URL, or null. First the PC's own (`desktop/attachment/thumbnail`, as the desktop window reads it):
 *  a 320 px JPEG of any decodable JPEG, PNG, GIF or WebP (an animated one's first frame; JPEG and PNG only on a PC before 1.5.6)
 *  whatever its size, in one small answer. When the PC refuses that call (a PC without it)
 *  or has none for the image (one it cannot decode over 512 KiB), the stored image itself (`readStoredImage`). A call the link
 *  lost fails instead: the original is never sent in its place. */
async function readAttachmentThumbnail(host: PhoneProtocolHost, ref: unknown): Promise<string | null> {
  if (typeof ref !== 'string' || !ATTACHMENT_REF.test(ref)) return null;
  const scaled = await host
    .client()
    .call('desktop/attachment/thumbnail' as never, { attachmentRef: ref } as never)
    .then(
      (answer) => (answer as { dataUrl?: unknown } | null)?.dataUrl,
      (error: unknown) => {
        if (refusedByPc(error)) return null;
        throw error;
      }
    );
  return typeof scaled === 'string' && scaled ? scaled : readStoredImage(host, ref);
}

/** The stored image of `ref` as a data URL, or null: no stored blob (gone or failing its content check), more than 2 MiB (decided
 *  before the rest is read), or no image by its bytes. The blob is read a page at a time (`blob/read`). */
async function readStoredImage(host: PhoneProtocolHost, ref: string): Promise<string | null> {
  let bytes = '';
  for (;;) {
    let page: string;
    try {
      const params = { digest: `sha256:${ref}`, offset: bytes.length, length: PAGE_BYTES };
      const answer = (await host.client().call('blob/read' as never, params as never)) as {
        bytesB64: string | Uint8Array;
      };
      page = binaryText(answer.bytesB64);
    } catch (error) {
      if (storedFileGone(error)) return null;
      throw error;
    }
    bytes += page;
    if (bytes.length > THUMBNAIL_MAX_BYTES) return null;
    if (page.length < PAGE_BYTES) break;
  }
  const mime = imageMime(bytes);
  return mime ? `data:${mime};base64,${btoa(bytes)}` : null;
}

/** The `size` bytes of one file by `method`, several ranges at a time, in order; each range keeps the call alive. */
function readRanges<T>(
  host: PhoneProtocolHost,
  size: number,
  method: string,
  file: Record<string, unknown>
): Promise<T[]> {
  return host.client().bulkReads.pages(
    0,
    size,
    LOCAL_PAGE_BYTES,
    async (offset, length) => {
      const page = (await rpc(host, method, { ...file, offset, length })) as T;
      host.transferProgress?.();
      return page;
    },
    { signal: host.signal }
  );
}

/** `readLocalFileAbs` (local-files.ts): the core checks the file as Node did and holds it open; its bytes come several ranges at a time
 *  from that one open file, joined in order, so the join is one version of it. */
async function readLocalFile(host: PhoneProtocolHost, path: unknown): Promise<unknown> {
  const { transferId, version, ...file } = (await rpc(host, 'projectFs/readLocal', {
    path: localPath(path),
    paged: true,
  })) as { transferId: string; version: string; size: number };
  try {
    const read = { transferId, version };
    const pages = file.size
      ? await readRanges<{ data: string | Uint8Array }>(host, file.size, 'transfer/readRange', read)
      : [];
    return { ...file, data: joinPages(pages.map((page) => page.data)) };
  } finally {
    await rpc(host, 'transfer/endRead', { transferId }).catch(() => undefined);
  }
}

/** The stored file `ref` of `size` bytes as base64, read several pages at a time (`blob/read`); null when the PC no longer has it. */
async function readStoredFile(host: PhoneProtocolHost, ref: unknown, size: unknown): Promise<string | null> {
  if (typeof ref !== 'string' || !ATTACHMENT_REF.test(ref)) return null;
  if (!size) return '';
  try {
    const blob = { digest: `sha256:${ref}` };
    const pages = await readRanges<{ bytesB64: string | Uint8Array }>(host, Number(size), 'blob/read', blob);
    const joined = joinPages(pages.map((page) => page.bytesB64));
    return typeof joined === 'string' ? joined : btoa(binaryText(joined));
  } catch (error) {
    if (storedFileGone(error)) return null;
    throw error;
  }
}

export const adapter: PhoneProtocolAdapter = {
  group: 'attachments',
  calls: {
    resolveLocalPaths: ([paths], host) => resolveLocalPaths(host, paths),
    readLocalFile: ([path], host) => readLocalFile(host, path),
    readStoredFile: ([ref, size], host) => readStoredFile(host, ref, size),
    readAttachmentThumbnail: ([ref], host) => readAttachmentThumbnail(host, ref),
    // The conversation's attachment staged in the PC's temp folder, with a one-file grant of that conversation.
    attachmentOpen: ([sessionId, attachmentId], host) => rpc(host, 'transfer/grant/mint', { sessionId, attachmentId }),
    // The request is checked first, then the project (Node's order); the core resolves the project's journal.
    projectRecovery: ([projectPath, input], host) => {
      const request = requiredProjectRecoveryRequest(input);
      return rpc(host, 'projectFs/recovery', { root: requiredString(projectPath, 'projectPath'), ...request });
    },
  },
};

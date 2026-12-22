import { t } from './i18n';

/** `signal`: the caller stops waiting, and the call leaves the call queue (remote-protocol-queue.ts `run`). */
export type Call = <T = unknown>(method: string, params?: unknown[], signal?: AbortSignal) => Promise<T>;

/** The stop of a download the user cancelled, or of a page closed while it is read. */
export function previewCancelled(): Error {
  return new DOMException(t('Cancelled'), 'AbortError');
}

export function isPreviewCancelled(error: unknown): boolean {
  return (error as { name?: unknown } | null)?.name === 'AbortError';
}

export function untilAborted<T>(work: Promise<T>, signal: AbortSignal): Promise<T> {
  return new Promise((resolve, reject) => {
    const stop = (): void => reject(previewCancelled());
    work.then(resolve, reject).finally(() => signal.removeEventListener('abort', stop));
    if (signal.aborted) stop();
    else signal.addEventListener('abort', stop, { once: true });
  });
}

/** `call` as one whole-file download or one page's load sees it: once `signal` stops, nothing is asked for and what is still out
 *  leaves the call queue. */
export function downloadCall(call: Call, signal?: AbortSignal): Call {
  if (!signal) return call;
  return async <T>(method: string, params: unknown[] = []): Promise<T> => {
    if (signal.aborted) throw previewCancelled();
    return untilAborted(call<T>(method, params, signal), signal);
  };
}

/** Raw bytes requested per range (host clamps to 4 MiB): ~1.33 MiB of base64 JSON per answer, or the bytes themselves on a
 *  binary-record session. */
export const REMOTE_PREVIEW_CHUNK_BYTES = 1024 * 1024;
/** Bytes of the ranges read ahead (every range after a file's first) asked for at once across every remote read of this page: three
 *  ranges, ~4 MiB of answers, half of the 8 MiB the relay leg and the core's waiting answers hold. A file's first range is not counted:
 *  it goes alone, as before, beside the ranges read ahead in the call queue's preview-range lane (remote-protocol-queue.ts). */
export const REMOTE_RANGES_IN_FLIGHT_BYTES = 3 * REMOTE_PREVIEW_CHUNK_BYTES;
const READS_AHEAD = 3;
/** Largest remote file or self-contained page document held in renderer memory. */
export const REMOTE_PREVIEW_MAX_BYTES = 64 * 1024 * 1024;
const MAX_VERSION_ATTEMPTS = 2;

export class RemoteFileTooLargeError extends Error {
  constructor(message = 'This file is too large to preview over remote access.') {
    super(message);
    this.name = 'RemoteFileTooLargeError';
  }
}

export class RemoteFileChangedError extends Error {
  constructor(message = 'This file changed while it was being read.') {
    super(message);
    this.name = 'RemoteFileChangedError';
  }
}

export class RemoteFileMimeRejectedError extends Error {
  readonly mime: string;
  constructor(mime: string) {
    super(`Unexpected MIME type: ${mime}`);
    this.name = 'RemoteFileMimeRejectedError';
    this.mime = mime;
  }
}

export interface RangeResult {
  /** Base64, or the raw bytes a binary-record session carries as they are. */
  data: string | Uint8Array;
  mime: string;
  offset: number;
  size: number;
  mtimeMs: number;
  /** The host's name for the file's content (device, inode, change and modification time, size); a host before 1.5.6 sends none. */
  version?: string;
}

export interface RemoteByteBudget {
  /** Reserves `bytes` immediately if available; returns `null` when waiting is needed. */
  tryAcquire(bytes: number): (() => void) | null;
  /** Waits in FIFO order until `bytes` fit within the cap, then reserves them. */
  acquire(bytes: number): Promise<() => void>;
}

interface ReadRemoteFileOptions {
  /** Checked on the first range; returning false throws RemoteFileMimeRejectedError before further reads. */
  acceptMime?: (mime: string) => boolean;
  /** Shared in-flight byte cap across concurrent reads. */
  byteBudget?: RemoteByteBudget;
  /** The bytes placed so far against the size of the version read, once per range. */
  onProgress?(received: number, total: number): void;
  /** The read starts over at the first byte: the file is no longer the version the bytes so far are of. */
  onRestart?(): void;
  /** A token the caller keeps across its reads of one file: a read that stops short leaves its bytes under it, and the next read
   *  given it goes on from the first byte missing while the host names the same content. The caller lets them go with
   *  `releaseRemoteFileResume`; a finished read lets them go itself. */
  resume?: object;
}

type FileContent = Pick<RangeResult, 'mime' | 'size' | 'mtimeMs' | 'version'>;

/** A whole-file read's bytes so far, all of one content of one file, and the tokens a later read may go on from them under. */
interface PartialRead {
  target: string;
  content: FileContent;
  out: Uint8Array;
  /** The length placed at each range's offset. */
  placed: Map<number, number>;
  received: number;
  holders: Set<object>;
  /** A read is placing bytes into it. */
  reading: boolean;
}

/** What the partial reads no read goes on with may hold together: one whole-file preview of the largest file read. Past it the
 *  oldest are let go. */
export const REMOTE_KEPT_READS_MAX_BYTES = REMOTE_PREVIEW_MAX_BYTES;
const partialReads = new WeakMap<object, PartialRead>();
/** The partial reads no read goes on with, oldest first. */
const keptReads = new Set<PartialRead>();
let keptBytes = 0;

/** Lets go of `partial`'s bytes under every token. */
function forget(partial: PartialRead): void {
  if (keptReads.delete(partial)) keptBytes -= partial.out.byteLength;
  for (const holder of partial.holders) partialReads.delete(holder);
  partial.holders.clear();
  partial.placed.clear();
  partial.out = new Uint8Array(0);
}

/** `partial` stopped short: kept for its tokens within the bound, else let go. */
function park(partial: PartialRead): void {
  partial.reading = false;
  if (!partial.holders.size) {
    forget(partial);
    return;
  }
  keptReads.add(partial);
  keptBytes += partial.out.byteLength;
  for (const oldest of keptReads) {
    if (keptBytes <= REMOTE_KEPT_READS_MAX_BYTES) break;
    forget(oldest);
  }
}

function bind(token: object, partial: PartialRead): void {
  if (partialReads.get(token) === partial) return;
  releaseRemoteFileResume(token);
  partialReads.set(token, partial);
  partial.holders.add(token);
}

/** Lets go of the bytes kept under `token`; they stay for other tokens holding them. */
export function releaseRemoteFileResume(token: object): void {
  const partial = partialReads.get(token);
  if (!partial) return;
  partialReads.delete(token);
  partial.holders.delete(token);
  if (!partial.holders.size && !partial.reading) forget(partial);
}

/** Lets a read given `to` go on from the bytes held under `from`. */
export function shareRemoteFileResume(from: object, to: object): void {
  const partial = partialReads.get(from);
  if (partial) bind(to, partial);
}

function firstMissing(partial: PartialRead): number {
  let offset = 0;
  while (partial.placed.get(offset)) offset += partial.placed.get(offset) ?? 0;
  return offset;
}

/** Shared in-flight byte cap across concurrent range reads (FIFO so large reads
 *  are never starved by small ones). */
export function createRemoteByteBudget(limit: number): RemoteByteBudget {
  let used = 0;
  const waiters: Array<{ bytes: number; grant: (release: () => void) => void }> = [];

  const makeRelease = (bytes: number): (() => void) => {
    let released = false;
    return () => {
      if (released) return;
      released = true;
      used = Math.max(0, used - bytes);
      while (waiters.length && used + waiters[0].bytes <= limit) {
        const next = waiters.shift();
        if (!next) break;
        used += next.bytes;
        next.grant(makeRelease(next.bytes));
      }
    };
  };

  const tryAcquire = (bytes: number): (() => void) | null => {
    if (waiters.length || used + bytes > limit) return null;
    used += bytes;
    return makeRelease(bytes);
  };

  const acquire = (bytes: number): Promise<() => void> => {
    const immediate = tryAcquire(bytes);
    if (immediate) return Promise.resolve(immediate);
    return new Promise((resolve) => {
      waiters.push({ bytes, grant: resolve });
    });
  };

  return { tryAcquire, acquire };
}

export function bytesFromBase64(data: string): Uint8Array {
  const raw = atob(data);
  const bytes = new Uint8Array(raw.length);
  for (let index = 0; index < raw.length; index += 1) bytes[index] = raw.charCodeAt(index);
  return bytes;
}

/** A range answer's bytes: decoded from base64, or as they came. */
export function rangeBytes(data: string | Uint8Array): Uint8Array {
  return typeof data === 'string' ? bytesFromBase64(data) : data;
}

/** Whether two range answers are of one file version: the host's content name too when it gives one. */
export function sameFileVersion(a: FileContent, b: FileContent): boolean {
  return a.size === b.size && Object.is(a.mtimeMs, b.mtimeMs) && a.mime === b.mime && a.version === b.version;
}

export function concat(parts: Uint8Array[]): Uint8Array {
  if (parts.length === 1) return parts[0];
  const out = new Uint8Array(parts.reduce((sum, part) => sum + part.length, 0));
  let at = 0;
  for (const part of parts) {
    out.set(part, at);
    at += part.length;
  }
  return out;
}

const rangesInFlight = createRemoteByteBudget(REMOTE_RANGES_IN_FLIGHT_BYTES);

/** Runs `read` of `length` bytes once its bytes fit the shared in-flight budget of ranges read ahead. */
async function withRangeBudget<T>(length: number, read: () => Promise<T>): Promise<T> {
  const release = await rangesInFlight.acquire(Math.min(length, REMOTE_RANGES_IN_FLIGHT_BYTES));
  try {
    return await read();
  } finally {
    release();
  }
}

/** Reads `[start, end)` in ranges of at most `chunk` bytes, up to three at once within the shared in-flight budget, handing each
 *  answer to `take` with its range. `take` returning false stops the read: no new range is asked for, and the call answers false once
 *  the ranges already out have settled. The first failure does the same, then rejects. */
export async function readRangesAhead<T>(
  start: number,
  end: number,
  chunk: number,
  read: (offset: number, length: number) => Promise<T>,
  take: (value: T, offset: number, length: number) => boolean
): Promise<boolean> {
  let next = start;
  let stopped = false;
  const failures: unknown[] = [];
  const worker = async (): Promise<void> => {
    while (!stopped && next < end) {
      const offset = next;
      const length = Math.min(chunk, end - offset);
      next += length;
      try {
        const answer = await withRangeBudget(length, async () =>
          stopped ? null : { value: await read(offset, length) }
        );
        if (answer && !stopped && !take(answer.value, offset, length)) stopped = true;
      } catch (error) {
        failures.push(error);
        stopped = true;
      }
    }
  };
  await Promise.all(Array.from({ length: Math.min(READS_AHEAD, Math.ceil((end - start) / chunk)) }, worker));
  if (failures.length) throw failures[0];
  return !stopped;
}

/** Reads a whole file in ranges from a single file version; refuses anything over `maxBytes` before the second range is asked for
 *  (size comes from the first range, read alone), then reads the rest several ranges at a time into place, and restarts once if
 *  `size`, `mtimeMs`, `mime` or the host's content name changes between ranges rather than splicing two versions. With `resume`,
 *  bytes are kept only from a host that names its content; a read holding them asks the first missing range first, alone: of the
 *  same content it goes on from there, else it starts over. */
export async function readRemoteFile(
  call: Call,
  target: [string, string, string | null],
  maxBytes: number,
  options?: ReadRemoteFileOptions
): Promise<{ parts: Uint8Array[]; mime: string; size: number }> {
  const byteBudget = options?.byteBudget;
  let releaseBudget: (() => void) | null = null;
  let reservedBytes = 0;
  const release = (): void => {
    const fn = releaseBudget;
    releaseBudget = null;
    reservedBytes = 0;
    fn?.();
  };
  const range = (offset: number, length: number): Promise<RangeResult> =>
    call<RangeResult>('previewProjectFileRange', [...target, offset, length]);
  const resume = options?.resume;
  const file = target.join('\0');
  // The partial read this read places into; parked when the read stops short.
  let current: PartialRead | undefined;
  const stopShort = (): void => {
    if (current) park(current);
    current = undefined;
  };
  try {
    let attempt = 0;
    while (attempt < MAX_VERSION_ATTEMPTS) {
      const kept = resume ? partialReads.get(resume) : undefined;
      const held = kept && kept.target === file && !kept.reading ? kept : undefined;
      if (held) {
        if (keptReads.delete(held)) keptBytes -= held.out.byteLength;
        held.reading = true;
      }
      current = held;
      const at = held ? firstMissing(held) : 0;
      const first = await range(at, REMOTE_PREVIEW_CHUNK_BYTES);
      if (held && !sameFileVersion(first, held.content)) {
        forget(held);
        current = undefined;
        options?.onRestart?.();
        continue;
      }
      if (options?.acceptMime && !options.acceptMime(first.mime)) throw new RemoteFileMimeRejectedError(first.mime);
      if (first.size > maxBytes) throw new RemoteFileTooLargeError();
      if (byteBudget && (!releaseBudget || first.size > reservedBytes)) {
        if (releaseBudget) release();
        const immediate = byteBudget.tryAcquire(first.size);
        reservedBytes = first.size;
        if (immediate) {
          releaseBudget = immediate;
        } else {
          // The file may change while the budget is awaited: read it again from the start.
          releaseBudget = await byteBudget.acquire(first.size);
          stopShort();
          continue;
        }
      }
      const size = first.size;
      if (!current) {
        const { mime, mtimeMs, version } = first;
        current = {
          target: file,
          content: { mime, size, mtimeMs, version },
          out: new Uint8Array(size),
          placed: new Map(),
          received: 0,
          holders: new Set(),
          reading: true,
        };
        if (resume && version) bind(resume, current);
      }
      const read = current;
      const out = read.out;
      /** The bytes of `answer` set in place, or -1 when it is of another version or leaves part of its range unread. */
      const place = (answer: RangeResult, offset: number, length: number): number => {
        if (!sameFileVersion(answer, read.content)) return -1;
        const bytes = rangeBytes(answer.data);
        if (bytes.length < Math.min(length, size - offset) || offset + bytes.length > size) return -1;
        out.set(bytes, offset);
        if (!read.placed.has(offset)) {
          read.placed.set(offset, bytes.length);
          // An answer longer than its range overlaps the next one: never count past the file.
          read.received = Math.min(size, read.received + bytes.length);
          options?.onProgress?.(read.received, size);
        }
        return bytes.length;
      };
      const head = place(first, at, REMOTE_PREVIEW_CHUNK_BYTES);
      const whole =
        head >= 0 &&
        (await readRangesAhead(
          at + head,
          size,
          REMOTE_PREVIEW_CHUNK_BYTES,
          async (offset, length) => (read.placed.has(offset) ? null : range(offset, length)),
          (answer, offset, length) => answer === null || place(answer, offset, length) >= 0
        ));
      // Whole, or of two versions: the bytes are of no later read.
      forget(read);
      current = undefined;
      if (whole) return { parts: [out], mime: read.content.mime, size };
      attempt += 1;
      if (attempt < MAX_VERSION_ATTEMPTS) options?.onRestart?.();
    }
    throw new RemoteFileChangedError();
  } finally {
    release();
    stopShort();
  }
}

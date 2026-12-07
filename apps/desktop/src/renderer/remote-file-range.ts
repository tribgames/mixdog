export type Call = <T = unknown>(method: string, params?: unknown[]) => Promise<T>;

/** Raw bytes requested per sequential round trip (host clamps to 4 MiB).
 *  ~2.67 MiB base64 JSON stays well inside the 8 MiB ordered/leg queue while
 *  remote-transport splits payloads above 1 MiB into ~64 KiB chunks with
 *  backpressure, keeping a 64 MiB read at 32 round trips. */
export const REMOTE_PREVIEW_CHUNK_BYTES = 2 * 1024 * 1024;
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
  data: string;
  mime: string;
  offset: number;
  size: number;
  mtimeMs: number;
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

/** Reads a whole file in sequential ranges from a single file version; refuses
 *  anything over `maxBytes` before the first byte moves (size comes from the
 *  first range), and restarts once if `size`, `mtimeMs` or `mime` changes
 *  between chunks rather than splicing two versions. */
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
  try {
    let attempt = 0;
    while (attempt < MAX_VERSION_ATTEMPTS) {
      let out: Uint8Array | null = null;
      let offset = 0;
      let expectedSize: number | null = null;
      let expectedMtimeMs: number | undefined;
      let expectedMime = 'application/octet-stream';
      let changed = false;
      let waitedForBudget = false;
      while (expectedSize === null || offset < expectedSize) {
        let range: RangeResult | null = await call<RangeResult>('previewProjectFileRange', [
          ...target,
          offset,
          REMOTE_PREVIEW_CHUNK_BYTES,
        ]);
        if (expectedSize === null && options?.acceptMime && !options.acceptMime(range.mime)) {
          throw new RemoteFileMimeRejectedError(range.mime);
        }
        if (range.size > maxBytes) throw new RemoteFileTooLargeError();
        if (expectedSize === null) {
          if (byteBudget && (!releaseBudget || range.size > reservedBytes)) {
            if (releaseBudget) release();
            const needed = range.size;
            const immediate = byteBudget.tryAcquire(needed);
            if (immediate) {
              releaseBudget = immediate;
              reservedBytes = needed;
            } else {
              range = null;
              releaseBudget = await byteBudget.acquire(needed);
              reservedBytes = needed;
              waitedForBudget = true;
              break;
            }
          }
          expectedSize = range.size;
          expectedMtimeMs = range.mtimeMs;
          expectedMime = range.mime;
          out = new Uint8Array(expectedSize);
        } else if (
          range.size !== expectedSize ||
          !Object.is(range.mtimeMs, expectedMtimeMs) ||
          range.mime !== expectedMime
        ) {
          changed = true;
          break;
        }
        const bytes = bytesFromBase64(range.data);
        if (!bytes.length) {
          if (offset < expectedSize) changed = true;
          break;
        }
        if (!out || offset + bytes.length > expectedSize) {
          changed = true;
          break;
        }
        out.set(bytes, offset);
        offset += bytes.length;
      }
      if (waitedForBudget) continue;
      if (!changed && out !== null && expectedSize !== null && offset === expectedSize) {
        return { parts: [out], mime: expectedMime, size: offset };
      }
      attempt += 1;
    }
    throw new RemoteFileChangedError();
  } finally {
    release();
  }
}

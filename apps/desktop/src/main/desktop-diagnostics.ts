import { appendFileSync, mkdirSync } from 'node:fs';
import { appendFile, mkdir, rename, rm, stat } from 'node:fs/promises';
import { dirname } from 'node:path';

interface DesktopDiagnosticContext {
  appVersion: string;
  packaged: boolean;
  bootId?: string;
  scenario?: string;
  platform?: string;
  arch?: string;
  pid?: number;
}

export interface DesktopDiagnostics {
  readonly filePath: string;
  /** The log of {@link READ_EVENTS}, beside `filePath`, under the same bound of its own. */
  readonly readsFilePath: string;
  write(event: string, details?: Readonly<Record<string, unknown>>): void;
  /** Writes the line, after every line still queued, before returning: for the quit path, where a force-killed process loses the queue. */
  writeSync(event: string, details?: Readonly<Record<string, unknown>>): void;
  flush(): Promise<void>;
}

interface DesktopDiagnosticsOptions {
  maxBytes?: number;
  now?: () => Date;
}

const DEFAULT_MAX_BYTES = 512 * 1024;
const MAX_PENDING_ENTRIES = 1_024;
/** Written on every transcript read and tab change, about four fifths of all lines: in a file of their own they do not push a
 *  start's lines out. */
const READ_EVENTS: ReadonlySet<string> = new Set(['renderer-transcript-read', 'renderer-view-observed']);

interface LineLog {
  write(line: string): void;
  /** Writes the queued lines, then `line`, before returning. */
  writeSync(line?: string): void;
  flush(): Promise<void>;
}

/** One bounded file: at `maxBytes` it becomes `<filePath>.1`, replacing the last one. */
function createLineLog(filePath: string, maxBytes: number): LineLog {
  const pending: Array<{ line: string; bytes: number }> = [];
  let dirCreated = false;
  let currentBytes: number | null = null;
  let draining: Promise<void> | null = null;

  const readActiveBytes = async (): Promise<number> => {
    try {
      return (await stat(filePath)).size;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === 'ENOENT') return 0;
      throw error;
    }
  };

  const rotateIfFull = async (nextBytes: number): Promise<void> => {
    // Verify on-disk state once per rotation window so deleting the active log externally keeps `.1` intact.
    currentBytes = await readActiveBytes();
    if (currentBytes <= 0 || currentBytes + nextBytes <= maxBytes) return;
    try {
      await rm(`${filePath}.1`, { force: true });
      await rename(filePath, `${filePath}.1`);
      currentBytes = 0;
    } catch (error: unknown) {
      if ((error as NodeJS.ErrnoException).code === 'ENOENT') {
        currentBytes = 0;
      } else {
        currentBytes = null;
        console.warn('Failed to rotate Mixdog desktop diagnostics:', error);
      }
    }
  };

  const drain = async (): Promise<void> => {
    while (pending.length > 0) {
      let chunk: Array<{ line: string; bytes: number }> | null = null;
      try {
        if (!dirCreated) {
          await mkdir(dirname(filePath), { recursive: true });
          dirCreated = true;
        }
        if (currentBytes === null) {
          currentBytes = await readActiveBytes();
        }
        if (pending.length === 0) break;
        if (currentBytes > 0 && currentBytes + pending[0].bytes > maxBytes) await rotateIfFull(pending[0].bytes);
        if (pending.length === 0) break;
        const baseBytes = currentBytes ?? 0;
        let batchBytes = pending[0].bytes;
        let take = 1;
        while (take < pending.length && baseBytes + batchBytes + pending[take].bytes <= maxBytes) {
          batchBytes += pending[take].bytes;
          take += 1;
        }
        chunk = pending.splice(0, take);
        const payload = chunk.length === 1 ? chunk[0].line : chunk.map((entry) => entry.line).join('');
        await appendFile(filePath, payload, { encoding: 'utf8', mode: 0o600 });
        if (currentBytes !== null) currentBytes += batchBytes;
      } catch (error: unknown) {
        dirCreated = false;
        currentBytes = null;
        if (!chunk) pending.shift();
        // Diagnostics must never become a new desktop failure path.
        console.warn('Failed to write Mixdog desktop diagnostics:', error);
      }
    }
  };

  const scheduleDrain = (): void => {
    if (draining) return;
    draining = Promise.resolve()
      .then(drain)
      .finally(() => {
        draining = null;
        if (pending.length > 0) scheduleDrain();
      });
  };

  const write = (line: string): void => {
    if (pending.length >= MAX_PENDING_ENTRIES) pending.shift();
    pending.push({ line, bytes: Buffer.byteLength(line) });
    scheduleDrain();
  };

  const writeSync = (line = ''): void => {
    const queued = pending.splice(0);
    const payload = queued.map((entry) => entry.line).join('') + line;
    if (!payload) return;
    try {
      if (!dirCreated) {
        mkdirSync(dirname(filePath), { recursive: true });
        dirCreated = true;
      }
      appendFileSync(filePath, payload, { encoding: 'utf8', mode: 0o600 });
      if (currentBytes !== null) currentBytes += Buffer.byteLength(payload);
    } catch (error: unknown) {
      dirCreated = false;
      currentBytes = null;
      console.warn('Failed to write Mixdog desktop diagnostics:', error);
    }
  };

  const flush = async (): Promise<void> => {
    while (draining || pending.length > 0) {
      if (!draining) scheduleDrain();
      await draining;
    }
  };

  return { write, writeSync, flush };
}

export function createDesktopDiagnostics(
  filePath: string,
  context: DesktopDiagnosticContext,
  options: DesktopDiagnosticsOptions = {}
): DesktopDiagnostics {
  const maxBytes = Math.max(4 * 1024, Number(options.maxBytes) || DEFAULT_MAX_BYTES);
  const now = options.now ?? (() => new Date());
  const readsFilePath = `${filePath.replace(/\.jsonl$/u, '')}-reads.jsonl`;
  const main = createLineLog(filePath, maxBytes);
  const reads = createLineLog(readsFilePath, maxBytes);

  const formatLine = (event: string, details: Readonly<Record<string, unknown>>): string =>
    `${JSON.stringify({
      schemaVersion: 1,
      at: now().toISOString(),
      event,
      pid: context.pid ?? process.pid,
      platform: context.platform ?? process.platform,
      arch: context.arch ?? process.arch,
      appVersion: context.appVersion,
      packaged: context.packaged,
      ...(context.bootId ? { bootId: context.bootId } : {}),
      ...(context.scenario ? { scenario: context.scenario } : {}),
      ...details,
    })}\n`;

  return {
    filePath,
    readsFilePath,
    write: (event, details = {}) => (READ_EVENTS.has(event) ? reads : main).write(formatLine(event, details)),
    writeSync: (event, details = {}) => {
      const line = formatLine(event, details);
      const own = READ_EVENTS.has(event) ? reads : main;
      (own === main ? reads : main).writeSync();
      own.writeSync(line);
    },
    flush: async () => {
      await Promise.all([main.flush(), reads.flush()]);
    },
  };
}

import type { WebContents } from 'electron';

import {
  RENDERER_MEMORY_CHANNEL,
  type RendererHeap,
  type RendererMemoryAsk,
  type RendererRelease,
} from '../shared/renderer-memory';
import { type IdleReclaimRun, purgeRendererMemory } from './idle-reclaim';
import type { shellRendererMemory } from './process-memory-diagnostics';

// Dropped caches shrink the renderer only once V8 collects them: read at once,
// afterKb always equalled beforeKb (8 of 8 records), so the record waits.
const RENDERER_RECLAIM_SETTLE_MS = 60_000;

interface AnswerPort {
  once(event: 'message', listener: (event: { data: unknown }) => void): unknown;
  once(event: 'close', listener: () => void): unknown;
  start(): void;
  close(): void;
}
type MemoryTarget = Pick<WebContents, 'isDestroyed' | 'postMessage'>;
type OpenChannel = () => Promise<{ port1: AnswerPort; port2: unknown }>;

const openChannel: OpenChannel = async () => {
  const { MessageChannelMain } = await import('electron');
  return new MessageChannelMain();
};

/** The preload's answer; null when the page cannot be asked, goes away first (the port closes with it), or `signal` ends
 *  the wait. Never rejects. */
async function askRenderer<T>(
  contents: MemoryTarget,
  ask: RendererMemoryAsk,
  signal: AbortSignal,
  open: OpenChannel
): Promise<T | null> {
  const channel = await open().catch(() => null);
  if (!channel) return null;
  const { port1, port2 } = channel;
  return new Promise<T | null>((resolve) => {
    const settle = (answer: T | null): void => {
      resolve(answer);
      signal.removeEventListener('abort', giveUp);
      port1.close();
    };
    const giveUp = () => settle(null);
    if (signal.aborted || contents.isDestroyed()) return giveUp();
    signal.addEventListener('abort', giveUp);
    port1.once('message', ({ data }) => settle(data as T));
    port1.once('close', giveUp);
    port1.start();
    try {
      contents.postMessage(RENDERER_MEMORY_CHANNEL, ask, [port2 as Electron.MessagePortMain]);
    } catch {
      giveUp();
    }
  });
}

export const readRendererHeap = (
  contents: MemoryTarget,
  signal: AbortSignal,
  open = openChannel
): Promise<RendererHeap | null> => askRenderer(contents, 'heap', signal, open);

export const releaseRendererPages = (
  contents: MemoryTarget,
  signal: AbortSignal,
  open = openChannel
): Promise<RendererRelease | null> => askRenderer(contents, 'release', signal, open);

interface ReclaimHooks {
  memory(): ReturnType<typeof shellRendererMemory>;
  /** Off: only the caches are dropped. */
  releasesPages: boolean;
  record(details: Readonly<Record<string, unknown>>): void;
}

/** Hands a heavy renderer's memory back and records what it holds once it settles. False when a reply streaming on screen
 *  put off the release of its pages. `heapAfter` is null where the user was back before the record. */
export async function reclaimRenderer(
  contents: MemoryTarget & Pick<WebContents, 'executeJavaScript'>,
  run: IdleReclaimRun,
  { memory, releasesPages, record }: ReclaimHooks,
  open = openChannel
): Promise<boolean> {
  const startedAt = Date.now();
  const before = memory();
  const heapBefore = await readRendererHeap(contents, run.signal, open);
  if (!run.wanted()) return true;
  if (!run.again) await purgeRendererMemory(contents);
  const release = releasesPages && run.wanted() ? await releaseRendererPages(contents, run.signal, open) : null;
  const putOff = release?.released === false;
  // Asked again and nothing changed: there is nothing to report.
  if (run.again && !release?.released) return !putOff;
  const totalMs = Date.now() - startedAt;
  setTimeout(() => {
    void readRendererHeap(contents, run.signal, open).then((heapAfter) => {
      const after = memory();
      record({
        beforeKb: before.workingSetKb,
        afterKb: after.workingSetKb,
        beforePrivateKb: before.privateKb,
        afterPrivateKb: after.privateKb,
        shellProcesses: before.processes,
        pagesReleased: release?.released ?? false,
        ...(release?.released ? { clearMs: release.clearMs } : {}),
        again: run.again,
        heapBefore,
        heapAfter,
        totalMs,
        settleMs: RENDERER_RECLAIM_SETTLE_MS,
      });
    });
  }, RENDERER_RECLAIM_SETTLE_MS).unref?.();
  return !putOff;
}

/** Writes each sample with the window's heap once its page answers. A page that has not answered by the next sample is
 *  waited for no longer: the earlier one is written without a heap, so a hung page never costs the record. */
export function createHeapSampler<S extends object>(
  readHeap: (signal: AbortSignal) => Promise<RendererHeap | null>,
  write: (sample: S & { rendererHeap: RendererHeap | null }) => void
): (sample: S) => void {
  let asking: AbortController | null = null;
  return (sample) => {
    asking?.abort();
    asking = new AbortController();
    void readHeap(asking.signal)
      .catch(() => null)
      .then((rendererHeap) => write({ ...sample, rendererHeap }));
  };
}

import type { IpcRenderer, WebFrame } from 'electron';

import {
  RENDERER_MEMORY_CHANNEL,
  type RendererHeap,
  type RendererMemoryAsk,
  type RendererRelease,
} from '../shared/renderer-memory';

/** Chromium's `performance.memory`: its sizes count V8's external memory, which `getHeapStatistics` leaves out. */
interface PageMemory {
  readonly usedJSHeapSize: number;
  readonly jsHeapSizeLimit: number;
}

const toKb = (bytes: number): number => Math.floor(bytes / 1024);

function readHeap(frame: Pick<WebFrame, 'getResourceUsage'>): RendererHeap {
  const v8 = process.getHeapStatistics();
  const blink = process.getBlinkMemoryInfo();
  const page = (performance as unknown as { memory?: PageMemory }).memory;
  // A process not locked to one site gets rounded sizes, up to 20 minutes old: the limit then differs from V8's own.
  const exact = page !== undefined && toKb(page.jsHeapSizeLimit) === v8.heapSizeLimit;
  return {
    v8UsedKb: v8.usedHeapSize,
    v8TotalKb: v8.totalHeapSize,
    v8PhysicalKb: v8.totalPhysicalSize,
    v8MallocedKb: v8.mallocedMemory,
    ...(exact ? { v8ExternalKb: Math.max(0, toKb(page.usedJSHeapSize) - v8.usedHeapSize) } : {}),
    blinkAllocatedKb: blink.allocated,
    blinkTotalKb: blink.total,
    resourcesKb: Object.fromEntries(
      Object.entries(frame.getResourceUsage()).map(([kind, usage]) => [kind, toKb((usage as { size: number }).size)])
    ),
  };
}

/** Whether a reply is being drawn where the user can see it (a conversation kept hidden, or a hidden window, is not). */
const streamsOnScreen = (): boolean =>
  document.visibilityState === 'visible' &&
  [...document.querySelectorAll('.message.streaming')].some((row) => row.checkVisibility());

/** `clearCache` drops Blink's unused resources and raises critical memory pressure, on which V8 and Blink collect and
 *  return their free pages. */
function releasePages(frame: Pick<WebFrame, 'clearCache'>): RendererRelease {
  if (streamsOnScreen()) return { released: false, clearMs: 0 };
  const startedAt = performance.now();
  frame.clearCache();
  return { released: true, clearMs: Math.round(performance.now() - startedAt) };
}

export function installRendererMemory(
  ipcRenderer: Pick<IpcRenderer, 'on'>,
  frame: Pick<WebFrame, 'clearCache' | 'getResourceUsage'>
): void {
  ipcRenderer.on(RENDERER_MEMORY_CHANNEL, (event, ask: RendererMemoryAsk) => {
    const [port] = event.ports;
    try {
      port?.postMessage(ask === 'release' ? releasePages(frame) : readHeap(frame));
    } catch {
      // Main waits for an answer or for the port to close.
      port?.close();
    }
  });
}

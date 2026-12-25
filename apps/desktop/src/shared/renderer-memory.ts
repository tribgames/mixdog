/** Main asks a shell window's preload on this channel; the answer comes on the port the ask carries. Sizes only, never
 *  content. */
export const RENDERER_MEMORY_CHANNEL = 'mixdog:renderer-memory';

export type RendererMemoryAsk = 'heap' | 'release';

/** Where the window's process keeps its memory, in KB. */
export interface RendererHeap {
  v8UsedKb: number;
  v8TotalKb: number;
  v8PhysicalKb: number;
  v8MallocedKb: number;
  /** Buffers and strings V8 keeps outside its heap; absent where Chromium only gives rounded figures. */
  v8ExternalKb?: number;
  /** Blink's garbage-collected heap (DOM, style, layout). */
  blinkAllocatedKb: number;
  blinkTotalKb: number;
  /** Blink's cache of loaded resources (decoded images, script and style text, fonts), by kind. */
  resourcesKb: Record<string, number>;
}

/** `released: false`: a reply was streaming on screen, so nothing was cleared. */
export interface RendererRelease {
  released: boolean;
  clearMs: number;
}

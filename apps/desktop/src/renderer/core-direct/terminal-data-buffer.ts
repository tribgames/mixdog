export interface TerminalDataEvent {
  id: string;
  data: string;
  /** The data is the screen to draw anew, not a continuation of what was sent. */
  reset?: true;
  /** A reset's grids, as the core answered them (`terminalReplayGrids` reads them). */
  replayGrids?: unknown;
}

interface PendingTerminalData {
  chunks: string[];
  charCount: number;
  timer: ReturnType<typeof setTimeout> | null;
}

interface TerminalProducerFlowControl {
  pause(id: string): void;
  resume(id: string): void;
}

/** Coalesce bursty terminal output before the page's listeners get it, holding the core's producer back while the page has not parsed it. */
export class TerminalDataBufferer {
  private readonly pending = new Map<string, PendingTerminalData>();
  private readonly inFlightChars = new Map<string, number>();
  private readonly pausedProducers = new Set<string>();
  private readonly generations = new Map<string, number>();
  private nextGeneration = 0;
  private readonly delayMs: number;
  private readonly highWatermarkChars: number;
  private readonly lowWatermarkChars: number;
  private readonly leadingEdge: boolean;
  private readonly lastDeliveredAt = new Map<string, number>();

  constructor(
    private readonly deliver: (event: TerminalDataEvent, gen: number) => void,
    delayMs: number | { delayMs?: number; leadingEdge?: boolean } = 5,
    highWatermarkChars = 256 * 1024,
    private readonly producerFlow?: TerminalProducerFlowControl,
    lowWatermarkChars = Math.max(1, Math.floor(highWatermarkChars / 8)),
    private readonly hasConsumer?: (id: string) => boolean
  ) {
    this.leadingEdge = typeof delayMs === 'object' && delayMs.leadingEdge === true;
    this.delayMs = Math.max(0, Math.round(typeof delayMs === 'number' ? delayMs : (delayMs.delayMs ?? 5)));
    this.highWatermarkChars = Math.max(1, Math.round(highWatermarkChars));
    this.lowWatermarkChars = Math.max(0, Math.min(this.highWatermarkChars - 1, Math.round(lowWatermarkChars)));
  }

  private canDeliver(id: string): boolean {
    return this.hasConsumer ? this.hasConsumer(id) : true;
  }

  private ensureGeneration(id: string): number {
    let gen = this.generations.get(id);
    if (gen === undefined) {
      gen = ++this.nextGeneration;
      this.generations.set(id, gen);
    }
    return gen;
  }

  push(event: TerminalDataEvent): void {
    const id = String(event?.id || '');
    const data = String(event?.data || '');
    if (!id || !data) return;
    this.ensureGeneration(id);
    const existing = this.pending.get(id);
    if (existing) {
      existing.chunks.push(data);
      existing.charCount += data.length;
      this.updateProducerFlow(id);
      return;
    }
    if (!this.canDeliver(id)) {
      this.pending.set(id, { chunks: [data], charCount: data.length, timer: null });
      this.updateProducerFlow(id);
      return;
    }
    // Send the first output after an idle window immediately. Continued bursts
    // still coalesce, and an occupied in-flight window still waits for its ACK.
    const lastDelivery = this.lastDeliveredAt.get(id);
    const sinceLastDelivery = lastDelivery === undefined ? Infinity : performance.now() - lastDelivery;
    const waitMs = this.leadingEdge ? Math.max(0, this.delayMs - sinceLastDelivery) : this.delayMs;
    const timer = waitMs > 0 ? setTimeout(() => this.flush(id), waitMs) : null;
    this.pending.set(id, { chunks: [data], charCount: data.length, timer });
    this.updateProducerFlow(id);
    if (!timer) this.flush(id);
  }

  flush(id: string, force = false): void {
    const buffered = this.pending.get(id);
    if (!buffered) return;
    if (!this.canDeliver(id)) {
      if (buffered.timer) clearTimeout(buffered.timer);
      buffered.timer = null;
      return;
    }
    const inFlight = this.inFlightChars.get(id) || 0;
    const available = this.highWatermarkChars - inFlight;
    if (!force && available <= 0) {
      if (buffered.timer) clearTimeout(buffered.timer);
      buffered.timer = null;
      return;
    }
    if (buffered.timer) clearTimeout(buffered.timer);
    const joined = buffered.chunks.join('');
    const data = force ? joined : joined.slice(0, available);
    const remainder = force ? '' : joined.slice(data.length);
    if (remainder) {
      this.pending.set(id, { chunks: [remainder], charCount: remainder.length, timer: null });
    } else {
      this.pending.delete(id);
    }
    if (!data) return;
    const gen = this.ensureGeneration(id);
    if (!force) {
      this.inFlightChars.set(id, inFlight + data.length);
    }
    if (this.leadingEdge) this.lastDeliveredAt.set(id, performance.now());
    this.deliver({ id, data }, gen);
  }

  flushAll(): void {
    for (const id of [...this.pending.keys()]) this.flush(id);
  }

  /** Release IPC pressure only after xterm has parsed the corresponding data for the active buffer generation. */
  acknowledge(id: string, charCount: number, gen?: number): void {
    const terminalId = String(id || '');
    const count = Math.floor(Number(charCount));
    if (!terminalId || !Number.isFinite(count) || count <= 0) return;
    if (gen !== undefined && gen !== this.generations.get(terminalId)) return;
    const current = this.inFlightChars.get(terminalId) || 0;
    if (current <= 0) return;
    const next = Math.max(0, current - count);
    if (next > 0) this.inFlightChars.set(terminalId, next);
    else this.inFlightChars.delete(terminalId);
    if (next < this.highWatermarkChars && this.pending.has(terminalId)) {
      this.flush(terminalId);
    }
    this.updateProducerFlow(terminalId);
  }

  /** Replaces what the window shows of the tab: the output not yet sent is dropped, and `data` goes out at once as a reset
   * when a consumer is subscribed, with the grids it was written at, counted as in flight until acknowledged. */
  reset(id: string, data: string, replayGrids?: unknown): void {
    const terminalId = String(id || '');
    if (!terminalId) return;
    const buffered = this.pending.get(terminalId);
    if (buffered?.timer) clearTimeout(buffered.timer);
    this.pending.delete(terminalId);
    const gen = ++this.nextGeneration;
    this.generations.set(terminalId, gen);
    if (!this.canDeliver(terminalId)) {
      this.inFlightChars.delete(terminalId);
      this.lastDeliveredAt.delete(terminalId);
      this.updateProducerFlow(terminalId);
      return;
    }
    if (data) this.inFlightChars.set(terminalId, data.length);
    else this.inFlightChars.delete(terminalId);
    if (this.leadingEdge) this.lastDeliveredAt.set(terminalId, performance.now());
    this.deliver({ id: terminalId, data, reset: true, ...(replayGrids !== undefined ? { replayGrids } : {}) }, gen);
    this.updateProducerFlow(terminalId);
  }

  /** Drop all accounting for a disposed PTY and guarantee that a producer
   * paused under the old terminal id cannot remain wedged. */
  release(id: string): void {
    const terminalId = String(id || '');
    if (!terminalId) return;
    const buffered = this.pending.get(terminalId);
    if (buffered?.timer) clearTimeout(buffered.timer);
    this.pending.delete(terminalId);
    this.inFlightChars.delete(terminalId);
    this.lastDeliveredAt.delete(terminalId);
    this.generations.delete(terminalId);
    this.resumeProducer(terminalId);
  }

  private pendingChars(id: string): number {
    return (this.inFlightChars.get(id) || 0) + (this.pending.get(id)?.charCount || 0);
  }

  private updateProducerFlow(id: string): void {
    if (!this.producerFlow) return;
    const pendingChars = this.pendingChars(id);
    if (!this.pausedProducers.has(id)) {
      if (pendingChars > this.highWatermarkChars) {
        try {
          this.producerFlow.pause(id);
          this.pausedProducers.add(id);
        } catch {
          // The renderer queue remains bounded even if producer flow control fails.
        }
      }
      return;
    }
    if (pendingChars < this.lowWatermarkChars) this.resumeProducer(id);
  }

  private resumeProducer(id: string): void {
    if (!this.pausedProducers.delete(id)) return;
    try {
      this.producerFlow?.resume(id);
    } catch {
      // Teardown must continue even if the PTY exited while paused.
    }
  }

  dispose(): void {
    for (const id of [...this.pending.keys()]) this.flush(id, true);
    for (const id of [...this.pausedProducers]) this.resumeProducer(id);
    this.inFlightChars.clear();
    this.lastDeliveredAt.clear();
    this.generations.clear();
  }
}

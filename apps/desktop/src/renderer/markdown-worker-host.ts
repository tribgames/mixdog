import type { MarkdownAstRoot } from './markdown-ast';
import { rememberMarkdownAstWeight } from './markdown-ast-weight';

export type MarkdownParsePriority = 'high' | 'normal' | 'low';

const PRIORITY_RANK: Record<MarkdownParsePriority, number> = {
  high: 0,
  normal: 1,
  low: 2,
};

interface MarkdownWorkerResponse {
  id: number;
  root?: MarkdownAstRoot;
  retainedChars?: number;
  error?: string;
}

interface PendingMarkdownRequest {
  text: string;
  resolve(root: MarkdownAstRoot): void;
  reject(error: Error): void;
}

interface QueuedMarkdownRequest extends PendingMarkdownRequest {
  priority: MarkdownParsePriority;
}

export const DEFAULT_IDLE_TIMEOUT_MS = 60_000;

/** Owns only worker lifetime, priority dispatch, and delivery; cache/fallback
 *  policy stays in the client. Keeps one parse in flight on the worker so
 *  higher-priority visible rows preempt queued offscreen and prefetch parses. */
export class MarkdownWorkerHost {
  private worker: Worker | null = null;
  private failure: Error | null = null;
  private sequence = 0;
  private idleTimer: ReturnType<typeof setTimeout> | null = null;
  private readonly pending = new Map<number, PendingMarkdownRequest>();
  private readonly queued: QueuedMarkdownRequest[] = [];
  private pumpScheduled = false;

  constructor(
    private readonly createWorker: () => Worker = () => {
      if (typeof Worker === 'undefined') throw new Error('Markdown Worker is unavailable');
      return new Worker(new URL('./markdown-parser.worker.ts', import.meta.url), {
        type: 'module',
        name: 'mixdog-markdown-parser',
      });
    },
    private idleTimeoutMs: number = DEFAULT_IDLE_TIMEOUT_MS
  ) {}

  /** False once the worker failed; nothing should be sent speculatively then. */
  get available(): boolean {
    return this.failure === null;
  }

  /** True while a worker instance is currently alive. */
  get active(): boolean {
    return this.worker !== null;
  }

  /** Whether the worker, up, is idle, on `text` already, or on a text of at most `short` units: it gets to `text` soon. */
  reaches(text: string, short: number): boolean {
    if (!this.worker) return false;
    for (const running of this.pending.values()) return running.text === text || running.text.length <= short;
    return true;
  }

  parse(text: string, priority: MarkdownParsePriority = 'high'): Promise<MarkdownAstRoot> {
    this.clearIdleTimer();
    return new Promise((resolve, reject) => {
      if (this.failure) {
        reject(this.failure);
        return;
      }
      this.queued.push({ text, priority, resolve, reject });
      if (priority === 'normal' && this.pending.size === 0) {
        this.schedulePump();
      } else {
        this.pump();
      }
    });
  }

  /** Starts the worker ahead of its first request; unused, it ends on the idle timeout as after any parse. */
  warm(): void {
    if (this.worker || this.failure || this.queued.length > 0) return;
    try {
      this.getWorker();
    } catch {
      return;
    }
    this.armIdleTimer();
  }

  /** Raises the priority of a queued request matching `text` (no-op if already in flight). */
  promote(text: string, priority: MarkdownParsePriority): void {
    const rank = PRIORITY_RANK[priority];
    let promoted = false;
    for (const item of this.queued) {
      if (item.text === text && PRIORITY_RANK[item.priority] > rank) {
        item.priority = priority;
        promoted = true;
      }
    }
    if (promoted && priority === 'high' && this.pending.size === 0) {
      this.pump();
    }
  }

  /** Answers the queued requests of `text` with `root`, parsed elsewhere: they are not sent. One already on the worker
   *  runs to its end. */
  settle(text: string, root: MarkdownAstRoot): void {
    for (let at = this.queued.length - 1; at >= 0; at -= 1) {
      const item = this.queued[at];
      if (item?.text !== text) continue;
      this.queued.splice(at, 1);
      item.resolve(root);
    }
  }

  /** Updates the idle timeout and re-arms the single idle timer when idle. */
  setIdleTimeoutMs(ms: number): void {
    this.idleTimeoutMs = ms;
    if (this.worker && this.pending.size === 0 && this.queued.length === 0) this.armIdleTimer();
  }

  /** Terminates the worker when no parse is in flight without marking it failed. */
  terminateIdle(): boolean {
    if (!this.worker || this.pending.size > 0 || this.queued.length > 0) return false;
    this.clearIdleTimer();
    const worker = this.worker;
    this.worker = null;
    worker.terminate();
    return true;
  }

  private schedulePump(): void {
    if (this.pumpScheduled) return;
    this.pumpScheduled = true;
    queueMicrotask(() => {
      this.pumpScheduled = false;
      this.pump();
    });
  }

  private nextQueued(): QueuedMarkdownRequest | undefined {
    const first = this.queued[0];
    if (!first) return undefined;
    let bestIndex = 0;
    let bestRank = PRIORITY_RANK[first.priority];
    for (let i = 1; i < this.queued.length && bestRank > 0; i += 1) {
      const candidate = this.queued[i];
      if (!candidate) continue;
      const rank = PRIORITY_RANK[candidate.priority];
      if (rank < bestRank) {
        bestRank = rank;
        bestIndex = i;
      }
    }
    return this.queued.splice(bestIndex, 1)[0];
  }

  private pump(): void {
    while (this.pending.size === 0 && this.queued.length > 0) {
      let worker: Worker;
      try {
        worker = this.getWorker();
      } catch (error) {
        const failure = error instanceof Error ? error : new Error(String(error));
        for (const item of this.queued.splice(0)) item.reject(failure);
        return;
      }
      const next = this.nextQueued();
      if (!next) return;
      const id = ++this.sequence;
      this.pending.set(id, { text: next.text, resolve: next.resolve, reject: next.reject });
      try {
        worker.postMessage({ id, text: next.text });
      } catch (error) {
        this.pending.delete(id);
        next.reject(error instanceof Error ? error : new Error(String(error)));
      }
    }
    if (this.pending.size === 0 && this.queued.length === 0) {
      this.armIdleTimer();
    }
  }

  private clearIdleTimer(): void {
    if (this.idleTimer !== null) {
      clearTimeout(this.idleTimer);
      this.idleTimer = null;
    }
  }

  private armIdleTimer(): void {
    this.clearIdleTimer();
    if (!this.worker || this.pending.size > 0 || this.queued.length > 0 || this.idleTimeoutMs <= 0) return;
    this.idleTimer = setTimeout(() => {
      this.idleTimer = null;
      this.terminateIdle();
    }, this.idleTimeoutMs);
    if (typeof this.idleTimer === 'object' && this.idleTimer !== null && 'unref' in this.idleTimer) {
      (this.idleTimer as { unref(): void }).unref();
    }
  }

  private fail(worker: Worker, error: Error): void {
    // Events already queued by a failed worker are ignored after it retires.
    if (this.worker !== worker) return;
    this.clearIdleTimer();
    this.failure = error;
    this.worker = null;
    worker.terminate();
    for (const request of this.pending.values()) request.reject(error);
    this.pending.clear();
    for (const item of this.queued.splice(0)) item.reject(error);
  }

  private getWorker(): Worker {
    if (this.worker) return this.worker;
    if (this.failure) throw this.failure;
    let worker: Worker;
    try {
      worker = this.createWorker();
    } catch (error) {
      const failure = error instanceof Error ? error : new Error(String(error));
      this.failure = failure;
      throw failure;
    }
    this.worker = worker;
    worker.addEventListener('message', (event: MessageEvent<MarkdownWorkerResponse>) => {
      if (this.worker !== worker) return;
      const id = Number(event.data?.id);
      const request = this.pending.get(id);
      if (!request) return;
      this.pending.delete(id);
      if (event.data.error || !event.data.root) {
        request.reject(new Error(event.data.error || 'Markdown Worker returned no AST'));
      } else {
        rememberMarkdownAstWeight(event.data.root, event.data.retainedChars);
        request.resolve(event.data.root);
      }
      this.pump();
    });
    worker.addEventListener('error', (event) => {
      // Suppress the duplicate window error; the client recovers via its
      // renderer parser and a broken bootstrap is never retried in a loop.
      event.preventDefault?.();
      this.fail(worker, new Error(event.message || 'Markdown Worker failed'));
    });
    worker.addEventListener('messageerror', (event) => {
      event.preventDefault?.();
      this.fail(worker, new Error('Markdown Worker returned an unreadable response'));
    });
    return worker;
  }
}

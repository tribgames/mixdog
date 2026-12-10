/** Local user input on a page outranks the agent: a takeover aborts the agent
 *  commands already dispatched on that page; the ones not dispatched yet, and
 *  new ones, wait until the user has been quiet for a moment, then run in the
 *  order they came. A page the user's input reached stays changed for the
 *  agent until an observation of that page succeeds. */
import type { BrowserCommand } from './host-types';
import { browserCancellation } from './settle';

const LOCAL_INPUT_QUIET_MS = 1_000;
const LOCAL_INPUT_TAKEOVER =
  'Browser command interrupted by local user input. An earlier action may have completed; do not replay it. Wait until the user is idle, then observe the page again.';
export const PAGE_CLOSED_WAITING =
  'Browser page closed while the command waited for the user; nothing was sent. Call list_tabs to see what is open.';
export const USER_STILL_USING =
  "The user was still using the browser page when the command's time ran out; nothing was sent. Try again once the user is done.";
export const USER_CHANGED_PAGE =
  'The user used the browser page after it was last observed, so the command was not sent; nothing was done. Observe the page again before acting.';

interface Waiter {
  /** The page the command was aimed at when it came. */
  aimed?: string;
  start(): void;
  fail(error: unknown): void;
}

/** How one command waits: the page it was aimed at, what is left of its ceiling, and where the time it waited goes. */
export interface LocalWait {
  aimed?: string;
  budgetMs: number;
  onWaited(ms: number): void;
}

interface LocalInput {
  pending: number;
  held: boolean;
  until: number;
  /** Agent commands waiting for the user to let go, in the order they came. */
  waiters: Waiter[];
  /** The end of the quiet window, armed while a command waits for it. */
  timer?: ReturnType<typeof setTimeout>;
}

/** An agent command on a queue key, as a takeover finds it. */
export interface QueuedAgent {
  /** Its work started on the page, so its effect may already have happened. */
  dispatched: boolean;
  abort(reason: Error): void;
  /** Gives up its place in the queue and waits for the page again. */
  park(): void;
}

interface LocalInputQueueHost {
  /** Agent commands per queue key: a takeover aborts the dispatched ones and parks the rest. */
  agents: Map<string, Set<QueuedAgent>>;
  keyFor(command: BrowserCommand): string;
  executeSerialized<T>(
    command: BrowserCommand,
    requestSignal: AbortSignal | undefined,
    operation: (signal: AbortSignal) => Promise<T>,
    maxWaitMs?: number
  ): Promise<T>;
  /** The page a command or an input is on as things stand now. */
  pageOf?(command: BrowserCommand): string | undefined;
}

export function createLocalInputQueue(host: LocalInputQueueHost) {
  const localInput = new Map<string, LocalInput>();
  const { agents, keyFor, executeSerialized } = host;
  /** The pages the user's input reached since an observation of them last succeeded, with the turn of the last input. */
  const touched = new Map<string, number>();
  let inputTurn = 0;

  function touchedBy(command: BrowserCommand): void {
    const page = host.pageOf?.(command);
    if (page !== undefined) touched.set(page, ++inputTurn);
  }

  const holding = (local: LocalInput): boolean => local.pending > 0 || local.held || performance.now() < local.until;

  /** The quiet window ended: the record is forgotten and the waiting commands start in the order they came. */
  function release(key: string, local: LocalInput): void {
    clearTimeout(local.timer);
    local.timer = undefined;
    if (localInput.get(key) !== local) return;
    if (holding(local)) {
      schedule(key, local);
      return;
    }
    localInput.delete(key);
    for (const waiter of local.waiters.splice(0)) waiter.start();
  }

  /** Arms the end of the quiet window while a command waits; a running or held input arms it again when it ends. */
  function schedule(key: string, local: LocalInput): void {
    clearTimeout(local.timer);
    local.timer = undefined;
    if (!local.waiters.length || local.pending || local.held) return;
    local.timer = setTimeout(() => release(key, local), Math.max(local.until - performance.now(), 0));
  }

  /** Runs `start` once the user has let go of the key's page: now, or when the quiet window ends, after the
   *  commands already waiting. `fail` gets the caller's cancellation, the page closing, or the command's ceiling
   *  passing while the user still has the page. */
  function whenFree(
    key: string,
    signal: AbortSignal | undefined,
    wait: LocalWait,
    start: () => void,
    fail: (error: unknown) => void
  ): void {
    const quiet = localInput.get(key);
    if (quiet && !holding(quiet)) release(key, quiet);
    const local = localInput.get(key);
    if (!local) {
      start();
      return;
    }
    if (signal?.aborted) {
      fail(browserCancellation(signal));
      return;
    }
    const since = performance.now();
    const leave = () => {
      signal?.removeEventListener('abort', onAbort);
      clearTimeout(ceiling);
      const index = local.waiters.indexOf(waiter);
      if (index >= 0) local.waiters.splice(index, 1);
      wait.onWaited(performance.now() - since);
    };
    const onAbort = () => {
      leave();
      schedule(key, local);
      fail(browserCancellation(signal as AbortSignal));
    };
    const ceiling = setTimeout(
      () => {
        leave();
        schedule(key, local);
        fail(new Error(USER_STILL_USING));
      },
      Math.max(wait.budgetMs, 0)
    );
    const waiter: Waiter = {
      aimed: wait.aimed,
      start: () => {
        leave();
        start();
      },
      fail: (error) => {
        leave();
        fail(error);
      },
    };
    local.waiters.push(waiter);
    signal?.addEventListener('abort', onAbort, { once: true });
    schedule(key, local);
  }

  function interruptAgents(key: string): void {
    for (const agent of [...(agents.get(key) ?? [])]) {
      if (agent.dispatched) agent.abort(new Error(LOCAL_INPUT_TAKEOVER));
      else agent.park();
    }
  }

  /** The key's local-input record, with its quiet period restarted. */
  function touch(key: string): LocalInput {
    const local = localInput.get(key) ?? { pending: 0, held: false, until: 0, waiters: [] };
    local.until = performance.now() + LOCAL_INPUT_QUIET_MS;
    localInput.set(key, local);
    return local;
  }

  function interrupt(key: string): LocalInput {
    const local = touch(key);
    local.held = false;
    interruptAgents(key);
    schedule(key, local);
    return local;
  }

  function executeLocal<T>(
    command: BrowserCommand,
    operation: (signal: AbortSignal) => Promise<T>,
    options: { takeover: boolean; dropIfBusy?: boolean; held?: boolean; maxWaitMs?: number }
  ): Promise<T | undefined> {
    const key = keyFor(command);
    const group = agents.get(key);
    // Hover is expendable and must not cancel automation or build a backlog.
    if (options.dropIfBusy && group?.size) return Promise.resolve(undefined);
    if (!options.takeover) return executeSerialized(command, undefined, operation, options.maxWaitMs);
    touchedBy(command);
    const local = touch(key);
    local.pending += 1;
    interruptAgents(key);
    return executeSerialized(command, undefined, operation, options.maxWaitMs)
      .then((result) => {
        if (options.held !== undefined) local.held = options.held;
        return result;
      })
      .finally(() => {
        if (options.held === false) local.held = false;
        local.pending -= 1;
        local.until = performance.now() + LOCAL_INPUT_QUIET_MS;
        schedule(key, local);
      });
  }

  function releaseLocal(command: BrowserCommand): void {
    const key = keyFor(command);
    const local = localInput.get(key);
    if (!local) return;
    localInput.delete(key);
    clearTimeout(local.timer);
    local.timer = undefined;
    for (const waiter of local.waiters.splice(0)) waiter.fail(new Error(PAGE_CLOSED_WAITING));
  }

  /** The page closed: the commands waiting on it end unsent, never to run on whatever page comes next. */
  function releasePage(pageId: string): void {
    touched.delete(pageId);
    for (const local of localInput.values()) {
      for (const waiter of local.waiters.filter((candidate) => candidate.aimed === pageId)) {
        waiter.fail(new Error(PAGE_CLOSED_WAITING));
      }
    }
  }

  function interruptForLocal(command: BrowserCommand): void {
    touchedBy(command);
    interrupt(keyFor(command));
  }

  function holdLocal(command: BrowserCommand): () => void {
    touchedBy(command);
    const key = keyFor(command);
    const local = interrupt(key);
    local.pending += 1;
    let released = false;
    return () => {
      if (released) return;
      released = true;
      local.pending -= 1;
      local.until = performance.now() + LOCAL_INPUT_QUIET_MS;
      schedule(key, local);
    };
  }

  return {
    whenFree,
    executeLocal,
    releaseLocal,
    releasePage,
    interruptForLocal,
    holdLocal,
    /** Whether the user's input reached the page since the agent last observed it. */
    changed: (pageId: string): boolean => touched.has(pageId),
    /** The input so far: an observation that starts now sees up to here. */
    inputTurn: (): number => inputTurn,
    /** An observation of the page that started at `since` succeeded: the user's input up to then is seen. */
    observed(pageId: string, since: number): void {
      if ((touched.get(pageId) ?? Number.POSITIVE_INFINITY) <= since) touched.delete(pageId);
    },
  };
}

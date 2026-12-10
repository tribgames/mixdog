import {
  type BrowserCommand,
  type BrowserCommandResult,
  normalizeBrowserAction,
  OBSERVATION_ACTIONS,
  TABLESS_ACTIONS,
} from './host-types';
import { queueBarrier, trackQueueTail, waitForBarrier, type QueueLedger } from './command-queue-barrier';
import { commandQueueKey, type QueueKeyHost } from './command-queue-key';
import {
  createLocalInputQueue,
  PAGE_CLOSED_WAITING,
  type QueuedAgent,
  USER_CHANGED_PAGE,
} from './command-queue-local-input';
import { throwIfBrowserCancelled } from './settle';
import { timeBrowserCommand } from './timing';
import { createUserWait, type UserWaitClock } from './user-wait';
import { BROWSER_INPUT_EXPIRED } from '../../shared/browser-input-policy';

interface BrowserCommandQueueHost extends QueueLedger, QueueKeyHost {
  /** `userWait`: the command's clock, opened around anything it waits on the
   *  person for (an approval card), so the ceiling does not count that time. */
  run(command: BrowserCommand, signal?: AbortSignal, userWait?: UserWaitClock): Promise<BrowserCommandResult>;
  /** The per-command ceiling, which also cancels the work it was waiting on.
   *  It stands still while `userWait` has a wait open. */
  bounded<T>(
    operation: Promise<T>,
    timeoutMs: number,
    label: string,
    signal?: AbortSignal,
    onTimeout?: () => void,
    userWait?: UserWaitClock
  ): Promise<T>;
  readOnlyActions: ReadonlySet<string>;
  commandTimeoutMs: number;
  /** The page a command acts on as things stand now: its tab, or the selected page. */
  aimedPageId?(command: BrowserCommand): string | undefined;
  /** Whether the session still has the page. */
  pageExists?(sessionId: string, pageId: string): boolean;
}

/** Why a parked attempt of an agent command stopped; its caller waits for the next attempt instead. */
const PARKED = new Error('Browser command parked behind local user input.');

export function createBrowserCommandQueue(host: BrowserCommandQueueHost) {
  /** Agent commands per queue key, as a local takeover finds them. */
  const agents = new Map<string, Set<QueuedAgent>>();
  const {
    chains: commandChains,
    pendingReads,
    run: runCommand,
    bounded,
    readOnlyActions: READ_ONLY_ACTIONS,
    commandTimeoutMs: COMMAND_TIMEOUT_MS,
  } = host;
  const keyFor = (command: BrowserCommand): string => commandQueueKey(host, command);
  const local = createLocalInputQueue({
    agents,
    keyFor,
    executeSerialized,
    pageOf: (command) => host.aimedPageId?.(command),
  });

  function releaseAgent(key: string, agent: QueuedAgent): void {
    const group = agents.get(key);
    group?.delete(agent);
    if (!group?.size) agents.delete(key);
  }

  function executeSerialized<T = BrowserCommandResult>(
    command: BrowserCommand,
    requestSignal?: AbortSignal,
    operation?: (signal: AbortSignal) => Promise<T>,
    maxWaitMs?: number
  ): Promise<T> {
    const key = keyFor(command);
    if (operation) return enqueue(command, key, requestSignal, operation, maxWaitMs);
    // An agent command waits while the user holds its page, and one a takeover finds still queued waits again: either
    // way it runs once the page is free, in the order it came, on the page it was aimed at. Its ceiling counts the wait.
    // A command that waited was aimed from an observation older than the user's input (no agent command completes on
    // a held page), and so was one for a page the user's input reached since the agent last observed it: only an
    // observation goes on, and one of that page that succeeds clears it.
    const aimed = host.aimedPageId?.(command);
    const owner = host.sessionId?.(command) ?? '';
    const action = normalizeBrowserAction(command);
    const observation = OBSERVATION_ACTIONS.has(action);
    const onPage = !TABLESS_ACTIONS.has(action);
    // A command that loads a document into the page depends on nothing the user did there, and answers the page as it
    // is then.
    const fresh = observation || action === 'navigate' || action === 'open';
    let waited = false;
    let heldMs = 0;
    return new Promise<T>((resolve, reject) => {
      const start = () => {
        if (waited && aimed && host.pageExists && !host.pageExists(owner, aimed)) {
          reject(new Error(PAGE_CLOSED_WAITING));
          return;
        }
        // A command that named no tab was for the tab shown: the user on another one now is not taken back to it.
        const switched = !command.tab && aimed !== undefined && host.aimedPageId?.(command) !== aimed;
        const page = onPage ? (waited && aimed ? aimed : host.aimedPageId?.(command)) : undefined;
        const changed = page !== undefined && local.changed(page);
        if ((waited && (!observation || switched)) || (changed && !fresh)) {
          reject(new Error(USER_CHANGED_PAGE));
          return;
        }
        const bound = waited && aimed && command.tab !== aimed ? { ...command, tab: aimed } : command;
        const since = local.inputTurn();
        enqueue<T>(bound, key, requestSignal, undefined, undefined, admit, COMMAND_TIMEOUT_MS - heldMs).then(
          (result) => {
            if (fresh && page !== undefined) local.observed(page, since);
            resolve(result);
          },
          (error) => {
            if (error !== PARKED) reject(error);
          }
        );
      };
      const onWaited = (ms: number) => {
        waited = true;
        heldMs += ms;
      };
      const admit = () =>
        local.whenFree(key, requestSignal, { aimed, budgetMs: COMMAND_TIMEOUT_MS - heldMs, onWaited }, start, reject);
      admit();
    });
  }

  function enqueue<T>(
    command: BrowserCommand,
    key: string,
    requestSignal?: AbortSignal,
    operation?: (signal: AbortSignal) => Promise<T>,
    maxWaitMs?: number,
    park?: () => void,
    timeoutMs = COMMAND_TIMEOUT_MS
  ): Promise<T> {
    const enqueuedAt = performance.now();
    const readOnly = !operation && READ_ONLY_ACTIONS.has(normalizeBrowserAction(command));
    const reads = pendingReads.get(key);
    const barrier = queueBarrier(commandChains.get(key), reads, readOnly);
    const controller = new AbortController();
    let agent: QueuedAgent | undefined;
    if (park) {
      const queued: QueuedAgent = {
        dispatched: false,
        abort: (reason) => controller.abort(reason),
        park: () => {
          releaseAgent(key, queued);
          controller.abort(PARKED);
          park();
        },
      };
      agent = queued;
      const group = agents.get(key) ?? new Set<QueuedAgent>();
      group.add(queued);
      agents.set(key, group);
    }
    const signal = requestSignal ? AbortSignal.any([requestSignal, controller.signal]) : controller.signal;
    const waitTimer =
      maxWaitMs === undefined
        ? undefined
        : setTimeout(() => controller.abort(new Error(BROWSER_INPUT_EXPIRED)), maxWaitMs);
    const ready = waitForBarrier(barrier, signal).finally(() => {
      if (waitTimer !== undefined) clearTimeout(waitTimer);
    });
    let dispatched: Promise<unknown> | undefined;
    const run = ready.then(async () => {
      throwIfBrowserCancelled(signal);
      if (agent) agent.dispatched = true;
      // Time the person takes to answer an approval is not the command's.
      const userWait = createUserWait();
      const execute = <Result>(work: () => Promise<Result>) => {
        const pending = work();
        dispatched = pending;
        return bounded(
          pending,
          timeoutMs,
          `browser ${String(command.action || 'command')}`,
          signal,
          () => controller.abort(new Error(`browser command exceeded ${COMMAND_TIMEOUT_MS}ms`)),
          userWait
        );
      };
      return operation
        ? execute(() => operation(signal))
        : (timeBrowserCommand(performance.now() - enqueuedAt, () =>
            execute(() => runCommand(command, signal, userWait))
          ) as Promise<T>);
    });
    // Cancellation releases the caller, not the actual operation. A local
    // takeover must outlast any dispatch that has not acknowledged abort.
    const tail = run
      .catch(() => undefined)
      .then(async () => {
        await dispatched?.catch(() => undefined);
        if (agent) releaseAgent(key, agent);
      });
    trackQueueTail(host, key, readOnly, reads, barrier, tail);
    return run;
  }

  return {
    commandQueueKey: keyFor,
    executeSerialized,
    executeLocal: local.executeLocal,
    releaseLocal: local.releaseLocal,
    releasePage: local.releasePage,
    interruptForLocal: local.interruptForLocal,
    holdLocal: local.holdLocal,
  };
}

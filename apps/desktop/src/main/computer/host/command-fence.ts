import { AsyncLocalStorage } from 'node:async_hooks';
import type { ComputerCommand } from '../shared/types';

/** What a relayed command is admitted through (a scope's `ScopeContext` is one). */
export interface CommandEndpoint {
  /** Aborts when the command may no longer act. */
  readonly signal: AbortSignal;
  /** Throws unless the command may still submit: called right before each request. */
  commit(): void;
  /** Counts one submitted request until it settled. */
  track(reply: Promise<unknown>): void;
  /** What the command's worker requests hide (`ComputerCommand.secrets`). */
  readonly secrets?: ComputerCommand['secrets'];
}

const fence = new AsyncLocalStorage<CommandEndpoint>();

/** Runs `run` with `endpoint` as the endpoint of everything it sends. */
export function underEndpoint<T>(endpoint: CommandEndpoint, run: () => Promise<T>): Promise<T> {
  return fence.run(endpoint, run);
}

/** The endpoint the caller runs under, if any. */
export function currentEndpoint(): CommandEndpoint | undefined {
  return fence.getStore();
}

/** Runs `run` under no endpoint: what it starts (a worker, its timers and listeners) outlives the command and is not its own. */
export function outsideEndpoint<T>(run: () => T): T {
  return fence.exit(run);
}

/** The endpoint of a command no automation scope relays (the loopback HTTP bridge, a capture): its caller's signal, and the
 *  desktop's Computer Use switch (`enabled`) as its admission; its requests are not counted for any scope. */
export function switchEndpoint(signal: AbortSignal, enabled: () => boolean): CommandEndpoint {
  return {
    signal,
    commit() {
      if (!enabled())
        throw new Error('computer use is unavailable; open the Mixdog desktop app and enable Computer Use in settings');
    },
    track() {},
  };
}

// Why a memory call found no memory database, mirroring the core's memory/service.rs `NotReady`: the step the database's opening has reached
// while it still runs, or why it ended. A display surface decides on the `code` (coded-error.ts), never on the English message, which is for
// the model and the logs.
import { carriedErrorCode } from './error-trailer';

export type MemoryOpeningPhase = 'installing' | 'creating' | 'starting' | 'recovering' | 'preparing';

/** The opening downloads and unpacks the database runtime. */
export const MEMORY_RUNTIME_INSTALLING = 'MEMORY_RUNTIME_INSTALLING';
/** The opening makes the database. */
export const MEMORY_RUNTIME_CREATING = 'MEMORY_RUNTIME_CREATING';
/** The database server starts. */
export const MEMORY_RUNTIME_STARTING = 'MEMORY_RUNTIME_STARTING';
/** The database server replays its log after an unclean shutdown. */
export const MEMORY_RUNTIME_RECOVERING = 'MEMORY_RUNTIME_RECOVERING';
/** The opening makes or migrates the memory tables. */
export const MEMORY_RUNTIME_PREPARING = 'MEMORY_RUNTIME_PREPARING';
/** The opening ended without the database; another opening may succeed (the message names the cause). */
export const MEMORY_RUNTIME_FAILED = 'MEMORY_RUNTIME_FAILED';
/** The database cannot use the folder Mixdog keeps it in, which only the user can change (the message says how). */
export const MEMORY_RUNTIME_UNSUPPORTED_PATH = 'MEMORY_RUNTIME_UNSUPPORTED_PATH';

/** The step each code of an opening that still runs names. */
export const MEMORY_RUNTIME_PHASES: Readonly<Record<string, MemoryOpeningPhase>> = {
  [MEMORY_RUNTIME_INSTALLING]: 'installing',
  [MEMORY_RUNTIME_CREATING]: 'creating',
  [MEMORY_RUNTIME_STARTING]: 'starting',
  [MEMORY_RUNTIME_RECOVERING]: 'recovering',
  [MEMORY_RUNTIME_PREPARING]: 'preparing',
};

export const MEMORY_RUNTIME_CODES: ReadonlySet<string> = new Set([
  ...Object.keys(MEMORY_RUNTIME_PHASES),
  MEMORY_RUNTIME_FAILED,
  MEMORY_RUNTIME_UNSUPPORTED_PATH,
]);

/** The memory runtime code an error carries, or undefined for any other `code`. */
export function memoryErrorCode(error: unknown): string | undefined {
  const code = carriedErrorCode(error, MEMORY_RUNTIME_CODES);
  return typeof code === 'string' && MEMORY_RUNTIME_CODES.has(code) ? code : undefined;
}

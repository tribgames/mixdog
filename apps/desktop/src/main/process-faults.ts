import { inspect } from 'node:util';

interface FaultEmitter {
  on(event: string, listener: (value: unknown) => void): unknown;
  once(event: string, listener: (value: unknown) => void): unknown;
}

/** Hands every error nothing handled to `record`, and the process keeps running: uncaught exceptions, rejections nobody
 *  handles, and a failed write of the process's own output. */
export function recordProcessFaults(
  record: (error: Error) => void,
  target: FaultEmitter & { stdout: FaultEmitter; stderr: FaultEmitter } = process
): void {
  const recordFault = (reason: unknown): void => record(reason instanceof Error ? reason : new Error(inspect(reason)));
  target.on('uncaughtException', recordFault);
  target.on('unhandledRejection', recordFault);
  for (const stream of [target.stdout, target.stderr]) {
    // Recording prints, so a stream that keeps failing (a full disk) would report itself without end: only its first
    // error is recorded.
    stream.once('error', recordFault);
    stream.on('error', () => {});
  }
}

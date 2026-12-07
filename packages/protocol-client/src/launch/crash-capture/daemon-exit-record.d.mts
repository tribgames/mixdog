export function describeExit(code: number | null, signal: string | null): string;
export function findCaptureRecordFor(
  pid: number,
  options?: { dir?: string }
): { file: string; record: Record<string, unknown> } | null;
export function recordForcedTermination(
  pid: number,
  options?: {
    by?: string;
    reason?: string;
    dir?: string;
    killerPid?: number;
    now?: () => number;
  }
): boolean;
export function reconcileLostDaemonCaptures(options?: {
  dir?: string;
  selfPid?: number;
  pidAlive?: (pid: number) => boolean;
  now?: () => number;
}): number;

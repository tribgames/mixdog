export function noteChildForcedTermination(
  child: unknown,
  info?: { by?: string; reason?: string; killerPid?: number }
): boolean;
export function beginDaemonSpawnCapture(options?: Record<string, unknown>): Record<string, unknown>;

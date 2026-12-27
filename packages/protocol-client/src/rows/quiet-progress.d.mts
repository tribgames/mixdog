export type QuietWaitKind = 'provider' | 'thinking' | 'model' | 'tool' | 'slot' | 'cancel' | '';

export interface QuietProgressParts {
  quietMs: number;
  minutes: number;
  wait: QuietWaitKind;
  tool: string;
  escalated: boolean;
}

export const QUIET_PROGRESS_CUE_MS: number;
export function quietProgressParts(
  quiet: { since?: unknown; wait?: unknown; tool?: unknown } | null | undefined,
  now: number,
  warnMs?: unknown
): QuietProgressParts | null;
export function quietProgressLabel(parts: QuietProgressParts | null): string;

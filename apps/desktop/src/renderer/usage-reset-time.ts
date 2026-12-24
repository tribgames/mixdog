import { formatElapsed } from './text-format';

const DAY_MINUTES = 24 * 60;

/** The minutes a reset time names: whole ones, or whole hours of them once it is a day or more away. */
function shownResetMinutes(remainingMs: number): number {
  const remaining = Number(remainingMs);
  if (!Number.isFinite(remaining) || remaining <= 0) return 0;
  const minutes = Math.ceil(remaining / 60_000);
  return minutes >= DAY_MINUTES ? Math.ceil(minutes / 60) * 60 : minutes;
}

/** Time to a usage reset: whole minutes, or whole hours once it is a day or more away (`3d 04h`). */
export function formatUsageResetRemaining(remainingMs: number): string {
  return formatElapsed(shownResetMinutes(remainingMs) * 60_000);
}

/** The same time in letters every language reads alike (`3D 04H`). */
export function usageResetLetters(remainingMs: number): string {
  const minutes = shownResetMinutes(remainingMs);
  const units: Array<[number, string]> = [
    [Math.floor(minutes / DAY_MINUTES), 'D'],
    [Math.floor((minutes % DAY_MINUTES) / 60), 'H'],
    [minutes % 60, 'M'],
  ];
  return units
    .filter(([count]) => count > 0)
    .map(([count, unit], index) => `${index > 0 ? String(count).padStart(2, '0') : count}${unit}`)
    .join(' ');
}

/** When the time left to `resetAt` next reads differently; null once it has passed. */
export function nextUsageResetTextAt(resetAt: number, now: number): number | null {
  const shown = shownResetMinutes(resetAt - now);
  if (shown === 0) return null;
  return resetAt - (shown - (shown > DAY_MINUTES ? 60 : 1)) * 60_000;
}

type UsageResetDisplayState = 'active' | 'assumed-reset' | 'unknown';

function usageResetDisplayState({
  resetAt,
  refreshedAt,
  verificationFailed,
  verifying = false,
  now = Date.now(),
}: {
  resetAt: number | null;
  refreshedAt: number;
  verificationFailed: boolean;
  verifying?: boolean;
  now?: number;
}): UsageResetDisplayState {
  if (resetAt === null || resetAt > now) return 'active';
  if (verificationFailed) return 'unknown';
  if (verifying) return 'assumed-reset';
  if (refreshedAt >= resetAt) return 'unknown';
  return 'assumed-reset';
}

export function usageResetPresentation({
  percent,
  resetAt,
  refreshedAt,
  verificationFailed,
  verifying = false,
  now = Date.now(),
}: {
  percent: number | null;
  resetAt: number | null;
  refreshedAt: number;
  verificationFailed: boolean;
  verifying?: boolean;
  now?: number;
}): { percent: number | null; resetTextOverride: '—' | null } {
  const state = usageResetDisplayState({
    resetAt,
    refreshedAt,
    verificationFailed,
    verifying,
    now,
  });
  if (state === 'assumed-reset') return { percent: 0, resetTextOverride: '—' };
  if (state === 'unknown') return { percent: null, resetTextOverride: '—' };
  return { percent, resetTextOverride: null };
}

export function nextUsageResetVerificationAt(resetAts: readonly number[], now = Date.now()): number | null {
  let next: number | null = null;
  for (const resetAt of resetAts) {
    if (!Number.isFinite(resetAt) || resetAt <= now) continue;
    if (next === null || resetAt < next) next = resetAt;
  }
  return next;
}

// Display rules for the 6-digit pairing code: `482·917` and a `m:ss` countdown.
import { formatCompactElapsed } from '../text-format';

export function formatPairCode(code: string): string {
  return /^\d{6}$/u.test(code) ? `${code.slice(0, 3)}·${code.slice(3)}` : code;
}

export function remainingLabel(expiresAt: number, now: number): string {
  return formatCompactElapsed(Math.ceil(Math.max(0, expiresAt - now) / 1000) * 1000);
}

/** Fraction of the code's life left, 0..1, for the progress bar. */
export function remainingFraction(expiresAt: number, now: number, lifetimeMs = 300_000): number {
  return Math.min(1, Math.max(0, (expiresAt - now) / lifetimeMs));
}

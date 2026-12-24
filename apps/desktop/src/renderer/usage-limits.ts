// A provider's limits as its row of the Usage page shows them: one reading for that page and for the composer's usage.
import { parseQuotaLimitScope, quotaScopeCoversModel } from './quota-continue';
import type { Subscription } from './subscription-providers';
import {
  usageResetRowAccount,
  usageResetRowProvider,
  usageResetWindowKeys,
  type UsageRecord,
  type UsageResetVerificationState,
} from './usage-dashboard-store';
import { usageShareText, usageToneClass } from './usage-percent';
import { usedPercent } from './usage-pin-entries';
import { usageResetPresentation } from './usage-reset-time';
import { usageRowKey, usageTimestamp, usageWindowLabel } from './usage-window-text';

export interface UsageLimit {
  /** Tells it from the other limits of its row. */
  id: string;
  /** What it is hidden and picked under (`usageRowKey`). */
  key: string;
  window: UsageRecord;
  /** Its name in letters (`7D FABLE`). */
  name: string;
  /** The share used, 0 to 100; null while a passed reset is not read again. */
  percent: number | null;
  /** That share as written. */
  share: string;
  /** Its tone class, a space before it; '' for none. */
  tone: string;
  resetAt: number | null;
  /** Stands in for the reset time once that has passed. */
  resetOverride: '—' | null;
}

function windowId(window: UsageRecord, index: number): string {
  return String(window.id || window.window || window.period || window.label || `window:${index}`);
}

/** The limits of one provider row or one of its accounts, in the provider's order, less the rows the user hid. The reset
 *  keys are taken over every window, so a hidden row never shifts another's. */
export function usageLimits(
  windows: readonly UsageRecord[],
  subscription: Subscription,
  {
    hidden,
    refreshedAt,
    verification,
    account = '',
    resetRow,
  }: {
    hidden: ReadonlySet<string>;
    refreshedAt: number;
    verification: UsageResetVerificationState;
    account?: string;
    resetRow?: UsageRecord;
  }
): UsageLimit[] {
  const resetKeys = usageResetWindowKeys(
    windows,
    resetRow ? usageResetRowProvider(resetRow, subscription.provider) : subscription.provider,
    resetRow ? usageResetRowAccount(resetRow) : account
  );
  return windows.flatMap((window, index) => {
    const key = usageRowKey(subscription.key, window);
    if (hidden.has(key)) return [];
    const resetAt = usageTimestamp(window.resetAt);
    const { percent, resetTextOverride } = usageResetPresentation({
      percent: usedPercent(window),
      resetAt,
      refreshedAt,
      verificationFailed: resetAt !== null && verification.failedWindowKeys.has(resetKeys[index]),
      verifying: resetAt !== null && verification.verifyingWindowKeys.has(resetKeys[index]),
    });
    return [
      {
        id: windowId(window, index),
        key,
        window,
        name: usageWindowLabel(window),
        percent,
        share: usageShareText(percent),
        tone: usageToneClass(percent),
        resetAt,
        resetOverride: resetTextOverride,
      },
    ];
  });
}

/** Whether `model` uses a limit up. One that names no models meters every model; an empty list is a meter that holds
 *  none. Without a model of its provider (''), only the limits over every model count. */
export function usageWindowCounts({ models, except }: UsageRecord, model: string): boolean {
  if (!Array.isArray(models) && !Array.isArray(except)) return true;
  if (!model || (Array.isArray(models) && models.length === 0)) return false;
  return quotaScopeCoversModel(parseQuotaLimitScope({ kind: 'model', models, except }), model);
}

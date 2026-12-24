import { useSyncExternalStore } from 'react';
import { useBotOrder } from './bot-order-store';
import { record } from './record-utils';
import { orderedSubscriptions, SUBSCRIPTIONS, type Subscription } from './subscription-providers';
import { getUsageDashboardSnapshot, subscribeUsageDashboard, type UsageRecord } from './usage-dashboard-store';
import { usageLimits, usageWindowCounts, type UsageLimit } from './usage-limits';
import { quotaWindows, subscriptionRow } from './usage-pin-entries';
import { usageTimestamp } from './usage-window-text';
import { useHiddenUsageRows } from './use-usage-rail-pin';
import { useUsageResetVerification } from './use-usage-reset-verification';

/** The route of the model in use. */
export interface ModelInUse {
  provider: string;
  model: string;
}

export interface ProviderLimit extends UsageLimit {
  /** Whether the model in use uses it up; for a provider that model is not of, whether every model does. */
  counts: boolean;
}

export interface ProviderUsage {
  subscription: Subscription['key'];
  provider: string;
  label: string;
  limits: ProviderLimit[];
}

/** The subscription whose row shows the quota of `provider`: its own, or the one that lists the same account's. */
function subscriptionFor(dashboard: UsageRecord, provider: string): Subscription | undefined {
  const rows = Array.isArray(dashboard.rows) ? dashboard.rows.map(record) : [];
  const shown = rows.find((row) => row.id === provider)?.sameQuotaAs || provider;
  return SUBSCRIPTIONS.find((subscription) => subscription.provider === shown);
}

function useUsage(inUse: ModelInUse): { usages: ProviderUsage[]; own: Subscription | undefined } {
  const { dashboard, refreshedAt } = useSyncExternalStore(subscribeUsageDashboard, getUsageDashboardSnapshot);
  const hidden = useHiddenUsageRows();
  const rows = orderedSubscriptions(useBotOrder()).map((subscription) => {
    const row = subscriptionRow(dashboard, subscription);
    return { subscription, row, windows: quotaWindows(row) };
  });
  const verification = useUsageResetVerification({
    resetAts: rows
      .flatMap(({ windows }) => windows)
      .map((window) => usageTimestamp(window.resetAt))
      .filter((at) => at !== null),
  });
  const own = subscriptionFor(dashboard, inUse.provider);
  const usages = rows.flatMap(({ subscription, row, windows }): ProviderUsage[] => {
    const model = subscription.key === own?.key ? inUse.model : '';
    const limits = usageLimits(windows, subscription, { hidden, refreshedAt, verification, resetRow: row }).map(
      (limit) => ({ ...limit, counts: usageWindowCounts(limit.window, model) })
    );
    if (limits.length === 0) return [];
    return [{ subscription: subscription.key, provider: subscription.provider, label: subscription.label, limits }];
  });
  return { usages, own };
}

/** Every connected provider that reports limits, with the limits its row of the Usage page shows, in that page's order.
 *  Reads the page's own store: mounted, it keeps that store live as the page does. */
export function useProviderUsages(inUse: ModelInUse): ProviderUsage[] {
  return useUsage(inUse).usages;
}

/** One provider's usage, by its subscription key or, for null, that of the provider the model in use belongs to; null
 *  while it reports no limits. */
export function useProviderUsage(subscription: string | null, inUse: ModelInUse): ProviderUsage | null {
  const { usages, own } = useUsage(inUse);
  const key = subscription ?? own?.key;
  return usages.find((usage) => usage.subscription === key) ?? null;
}

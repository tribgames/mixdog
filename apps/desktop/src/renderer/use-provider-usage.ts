import { useBotOrder } from './bot-order-store';
import { orderedSubscriptions, type Subscription } from './subscription-providers';
import { useSurfaceActive } from './surface-activity';
import { useUsageAccountPool } from './usage-account-pools';
import { getUsageDashboardSnapshot, subscribeUsageDashboard } from './usage-dashboard-store';
import { usageLimits, usageWindowCounts, type UsageLimit } from './usage-limits';
import { listingSubscription, quotaWindows, subscriptionOf, subscriptionRow } from './usage-pin-entries';
import { usageTimestamp } from './usage-window-text';
import { useStoreWhile } from './use-store-while';
import { useHiddenUsageRows } from './use-usage-rail-pin';
import { useUsageResetVerification } from './use-usage-reset-verification';

/** The route of the model in use. */
export interface ModelInUse {
  provider: string;
  model: string;
  /** The account the route is pinned to; none follows the selected one. */
  account?: string | null;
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

/** The usage of one subscription (`only`: its key, or null for the one the model in use draws on), or of every one. A
 *  route pinned to an account shows that account's limits, never another's while they are not known. */
function useUsages(inUse: ModelInUse, only?: string | null): ProviderUsage[] {
  const active = useSurfaceActive();
  const { dashboard, refreshedAt } = useStoreWhile(active, subscribeUsageDashboard, getUsageDashboardSnapshot);
  const hidden = useHiddenUsageRows(active);
  const order = useBotOrder(active && only === undefined);
  const routed = subscriptionOf(inUse.provider);
  const listed = listingSubscription(dashboard, inUse.provider);
  const concerned = !only || only === routed?.key || only === listed?.key;
  const pin = (concerned && routed && inUse.account) || '';
  const pool = useUsageAccountPool(window.mixdogDesktop, pin && routed ? routed.provider : '', active);
  // The dashboard's row is the selected account's reading.
  const apart = pin !== '' && pool?.selectedId !== pin;
  const own = apart ? routed : listed;
  const rows = orderedSubscriptions(order)
    .filter((subscription) => only === undefined || subscription.key === (only ?? own?.key))
    .map((subscription) => {
      if (apart && subscription.key === routed?.key) {
        const windows = pool?.accounts.find((account) => account.id === pin)?.windows ?? [];
        return { subscription, windows, account: pin };
      }
      const resetRow = subscriptionRow(dashboard, subscription);
      return { subscription, windows: quotaWindows(resetRow), resetRow };
    });
  const verification = useUsageResetVerification({
    active,
    resetAts: rows
      .flatMap(({ windows }) => windows)
      .map((window) => usageTimestamp(window.resetAt))
      .filter((at) => at !== null),
  });
  return rows.flatMap(({ subscription, windows, ...reading }): ProviderUsage[] => {
    const model = subscription.key === own?.key ? inUse.model : '';
    const limits = usageLimits(windows, subscription, { hidden, refreshedAt, verification, ...reading }).map(
      (limit) => ({ ...limit, counts: usageWindowCounts(limit.window, model) })
    );
    if (limits.length === 0) return [];
    return [{ subscription: subscription.key, provider: subscription.provider, label: subscription.label, limits }];
  });
}

/** Every connected provider that reports limits, with the limits its row of the Usage page shows, in that page's order.
 *  Reads the page's own store: on screen, it keeps that store live as the page does; hidden, it follows nothing. */
export function useProviderUsages(inUse: ModelInUse): ProviderUsage[] {
  return useUsages(inUse);
}

/** One provider's usage, by its subscription key or, for null, that of the provider the model in use belongs to; null
 *  while it reports no limits. */
export function useProviderUsage(subscription: string | null, inUse: ModelInUse): ProviderUsage | null {
  return useUsages(inUse, subscription)[0] ?? null;
}

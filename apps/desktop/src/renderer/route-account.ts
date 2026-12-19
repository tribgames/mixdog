// The account a route is pinned to (`account` on a model route), read against
// the provider's roster: its name, and why it cannot serve the route now.
import { t } from './i18n';
import { quotaScopeCoversModel } from './quota-continue';
import { type UsageAccount, type UsageAccountPool, useUsageAccountPools } from './usage-account-pools';
import { usageAccountName, usedPercent } from './usage-pin-entries';
import { displayUsagePercent } from './usage-percent';
import { usageResetText, usageWindowLabel } from './usage-window-text';

/** Why a pinned account cannot serve: gone from the roster, held by a limit, or at the user's usage cap. */
export type PinnedAccountProblem = 'missing' | 'limit' | 'cap';

export interface PinnedAccount {
  id: string;
  label: string;
  problem: PinnedAccountProblem | null;
}

/** What holds `account` for `model`: the limits over that model, read as the cap when only caps hold it, and the
 *  moment it serves again, when every one of them has lifted (null: not known). */
function accountHold(
  account: UsageAccount,
  model: string,
  now: number
): { problem: Exclude<PinnedAccountProblem, 'missing'>; until: number | null } | null {
  const held = account.holds.filter((hold) => quotaScopeCoversModel(hold.scope, model));
  if (!held.length) return null;
  const resets = held.map((hold) => hold.resetAt);
  const until = resets.every((at): at is number => at !== null && at > now) ? Math.max(...resets) : null;
  return { problem: held.every((hold) => hold.cap) ? 'cap' : 'limit', until };
}

/** The pin `id` of a route on `model` against `pool`; null when the route has no pin. A roster not read yet claims no
 *  problem. */
export function pinnedAccount(
  pool: UsageAccountPool | undefined,
  id: string,
  model: string,
  now = Date.now()
): PinnedAccount | null {
  if (!id) return null;
  if (!pool) return { id, label: id, problem: null };
  const account = pool.accounts.find((entry) => entry.id === id);
  if (!account) return { id, label: id, problem: 'missing' };
  return { id, label: usageAccountName(account), problem: accountHold(account, model, now)?.problem ?? null };
}

export function pinnedAccountProblemText(problem: PinnedAccountProblem): string {
  if (problem === 'missing') return t('The pinned account was not found');
  if (problem === 'cap') return t('The pinned account reached its usage cap');
  return t('The pinned account reached its limit');
}

/** An account's line in the list of a route on `model`: its usage per window, or what holds it for that model and when
 *  it serves again. */
export function accountStatusLine(
  account: UsageAccount,
  model: string,
  now = Date.now()
): { text: string; warning: boolean } {
  const hold = accountHold(account, model, now);
  if (hold) {
    const reason = hold.problem === 'cap' ? t('Usage cap reached') : t('Limit reached');
    return { text: hold.until === null ? reason : `${reason} · ${usageResetText(hold.until)}`, warning: true };
  }
  const text = account.windows
    .map((window) => ({ window, used: usedPercent(window) }))
    .filter(({ used }) => used !== null)
    .map(({ window, used }) => `${usageWindowLabel(window)} ${displayUsagePercent(used)}%`)
    .join(' · ');
  return { text, warning: false };
}

/** The pin of a route on `provider` / `model`, read from the shared roster while there is one. */
export function usePinnedAccount(provider: string, model: string, id: string): PinnedAccount | null {
  const pools = useUsageAccountPools(window.mixdogDesktop, provider ? [provider] : [], Boolean(provider && id));
  return pinnedAccount(pools.get(provider), id, model);
}

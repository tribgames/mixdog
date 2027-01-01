import { PROVIDER_PREFIX, providerOrder } from './bot-order-store';

// The subscriptions the usage flyout lists, in the order they have until the
// user arranges them, under the names the flyout and the subscription usage
// view both show.
export const SUBSCRIPTIONS = [
  { key: 'codex', label: 'Codex', provider: 'openai-oauth' },
  { key: 'claude', label: 'Claude', provider: 'anthropic-oauth' },
  { key: 'grok', label: 'Grok', provider: 'grok-oauth' },
  { key: 'muse-code', label: 'Muse Code', provider: 'muse-code-oauth' },
  { key: 'command-code', label: 'Command Code', provider: 'command-code-oauth' },
  { key: 'mimo', label: 'MiMo', provider: 'mimo-oauth' },
  { key: 'cursor', label: 'Cursor', provider: 'cursor-oauth' },
  { key: 'devin', label: 'Devin', provider: 'devin-oauth' },
  { key: 'antigravity', label: 'Antigravity OAuth', provider: 'antigravity-oauth' },
  // The unified Antigravity ACP OAuth provider; not listed when its row says
  // the OAuth entry shows the same quota (`sameQuotaAs`).
  { key: 'antigravity-acp', label: 'Antigravity ACP', provider: 'acp-antigravity' },
  { key: 'opencode-go-oauth', label: 'OpenCode Go OAuth', provider: 'opencode-go-oauth' },
] as const;

export type Subscription = (typeof SUBSCRIPTIONS)[number];

/** The subscriptions most people have, in the order and by the names they sign in to them. */
export const MAIN_SUBSCRIPTIONS = new Map([
  ['openai-oauth', 'ChatGPT'],
  ['anthropic-oauth', 'Claude'],
  ['grok-oauth', 'Grok'],
]);

/** The flyout's name for a subscription provider; null for any other. */
export function subscriptionLabel(provider: string): string | null {
  return SUBSCRIPTIONS.find((row) => row.provider === provider)?.label ?? null;
}

function subscriptionRank(provider: string): number {
  const index = SUBSCRIPTIONS.findIndex((row) => row.provider === provider);
  return index < 0 ? SUBSCRIPTIONS.length : index;
}

/** Subscription providers as every list of them shows them: the shared stored
 *  order (`stored`, bot-order-store), then the ones it does not name in the order above. */
export function subscriptionOrder(providers: readonly string[], stored: readonly string[]): string[] {
  const ranked = [...providers].sort((left, right) => subscriptionRank(left) - subscriptionRank(right));
  return providerOrder(PROVIDER_PREFIX, ranked, stored);
}

export function orderedSubscriptions(stored: readonly string[]): Subscription[] {
  const byProvider = new Map<string, Subscription>(SUBSCRIPTIONS.map((row) => [row.provider, row]));
  return subscriptionOrder([...byProvider.keys()], stored).flatMap((provider) => byProvider.get(provider) ?? []);
}

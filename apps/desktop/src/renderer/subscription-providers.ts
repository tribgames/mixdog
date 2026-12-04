// The subscriptions the usage flyout lists, in its order, under the names the
// flyout and the subscription usage view both show.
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
  // The Antigravity agent's own sign-in, read through whichever of its presets
  // reports it (the CLI's); not listed when its row says the OAuth entry
  // shows the same quota (`sameQuotaAs`).
  { key: 'antigravity-acp', label: 'Antigravity ACP', provider: 'acp-antigravity-cli' },
  { key: 'opencode-go-oauth', label: 'OpenCode Go OAuth', provider: 'opencode-go-oauth' },
  { key: 'stepfun', label: 'StepFun', provider: 'stepfun' },
] as const;

export type Subscription = (typeof SUBSCRIPTIONS)[number];

/** The flyout's name for a subscription provider; null for any other. */
export function subscriptionLabel(provider: string): string | null {
  return SUBSCRIPTIONS.find((row) => row.provider === provider)?.label ?? null;
}

/** The flyout's position of a subscription provider; any other sorts last. */
export function subscriptionRank(provider: string): number {
  const index = SUBSCRIPTIONS.findIndex((row) => row.provider === provider);
  return index < 0 ? SUBSCRIPTIONS.length : index;
}

import type { TranscriptItem } from './desktop-types';
import { t, uiFormatLocale } from './i18n';
import { carriedLast } from './list-carry';
import { clockText } from './time-format-preference';

/** Provider kinds the composer banner speaks to; only the first can be resumed at a reset. */
type QuotaFailureKind = 'quota_exhausted' | 'entitlement' | 'billing';

type QuotaFailure = {
  turnKey: string;
  kind: QuotaFailureKind;
  quota: { provider: string; model: string; resetAt: number | null };
  peakReason?: 'stepfun_peak_paused';
};

/** Where a transcript's last prompt or turn's end is, carried on from the list a frame made it from. */
const lastTurnEdge = carriedLast<TranscriptItem>((item) => item?.kind === 'user' || item?.kind === 'turndone');

const finiteTime = (value: unknown): number | null =>
  typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : null;

/** The failed turndone that ended the transcript on an exhausted provider
 *  quota, when no later turn has begun. */
export function latestQuotaFailure(items: readonly TranscriptItem[], turnKeys: readonly string[]): QuotaFailure | null {
  // The last prompt or turn's end decides: a prompt after the failure began a later turn.
  const index = lastTurnEdge(items);
  const item = items[index];
  if (item?.kind !== 'turndone') return null;
  const quota = item.quota as { provider?: unknown; model?: unknown; resetAt?: unknown } | null | undefined;
  if (String(item.status || '').toLowerCase() !== 'failed' || !quota || typeof quota.provider !== 'string') {
    return null;
  }
  const turnKey = turnKeys[index] || '';
  if (!turnKey) return null;
  // The persisted provider-kind descriptor decides; items without one
  // (older transcripts) are quota stops by their quota metadata alone.
  const descriptor = item.errorKind as { kind?: unknown; resetAt?: unknown; peakReason?: unknown } | null | undefined;
  const kind = descriptor && typeof descriptor.kind === 'string' ? descriptor.kind : 'quota_exhausted';
  if (kind !== 'quota_exhausted' && kind !== 'entitlement' && kind !== 'billing') return null;
  return {
    turnKey,
    kind,
    ...(descriptor?.peakReason === 'stepfun_peak_paused' ? { peakReason: 'stepfun_peak_paused' as const } : {}),
    quota: {
      provider: quota.provider,
      model: typeof quota.model === 'string' ? quota.model : '',
      resetAt: finiteTime(quota.resetAt) ?? finiteTime(descriptor?.resetAt),
    },
  };
}

export const quotaDismissKey = (sessionId: string, turnKey: string) => `${sessionId}:${turnKey}`;

/** The panel shows for a quota failure of an idle session that the user has
 *  not dismissed for that turn. */
export function quotaPanelVisible(state: {
  failure: QuotaFailure | null;
  sessionId: string;
  busy: boolean;
  dismissedKey: string;
}): boolean {
  const { failure, sessionId, busy, dismissedKey } = state;
  return Boolean(failure && sessionId && !busy && dismissedKey !== quotaDismissKey(sessionId, failure.turnKey));
}

/** Local HH:mm, prefixed with month/day when the reset is not today. */
export function quotaResetLabel(resetAt: number, now = Date.now()): string {
  const reset = new Date(resetAt);
  const time = clockText(reset, uiFormatLocale());
  return reset.toDateString() === new Date(now).toDateString()
    ? time
    : `${reset.getMonth() + 1}/${reset.getDate()} ${time}`;
}

/** Time left until `resetAt`, rounded up to whole minutes ("2h 15m"). */
export function quotaRemainingLabel(resetAt: number, now = Date.now()): string {
  const total = Math.max(0, Math.ceil((resetAt - now) / 60_000));
  const hours = Math.floor(total / 60);
  const minutes = total % 60;
  if (hours > 0 && minutes > 0) return t('{{hours}}h {{minutes}}m', { hours, minutes });
  if (hours > 0) return t('{{hours}}h', { hours });
  if (minutes > 0) return t('{{minutes}}m', { minutes });
  return t('Under 1m');
}

import type { TranscriptItem } from './desktop-types';
import { t, uiFormatLocale } from './i18n';
import { carriedLast } from './list-carry';
import { clockText } from './time-format-preference';

/** Provider kinds the composer banner speaks to; only the first can be resumed at a reset. */
type QuotaFailureKind = 'quota_exhausted' | 'entitlement' | 'billing';

export type QuotaLimitScope =
  | { kind: 'account' }
  | { kind: 'model'; models?: string[]; except?: string[] }
  | { kind: 'all'; scopes: QuotaLimitScope[] }
  | { kind: 'any'; scopes: QuotaLimitScope[] };

/** A stop the user's own settings made: the usage cap, a pin to a gone account, or a pinned account at its limit. */
export type QuotaHold = { kind: 'cap'; percent: number } | { kind: 'pinMissing' } | { kind: 'pinnedLimit' };

export type QuotaFailure = {
  turnKey: string;
  kind: QuotaFailureKind;
  quota: {
    provider: string;
    model: string;
    resetAt: number | null;
    scope?: QuotaLimitScope;
    hold?: QuotaHold;
    /** The account the stopped route was pinned to: the stop is that account's own. */
    account?: string;
  };
};

function parseQuotaHold(raw: unknown): QuotaHold | undefined {
  if (!raw || typeof raw !== 'object') return undefined;
  const hold = raw as { kind?: unknown; percent?: unknown };
  if (hold.kind === 'pinMissing') return { kind: 'pinMissing' };
  if (hold.kind === 'pinnedLimit') return { kind: 'pinnedLimit' };
  return hold.kind === 'cap' && typeof hold.percent === 'number' ? { kind: 'cap', percent: hold.percent } : undefined;
}

/** Where a transcript's last prompt or turn's end is, carried on from the list a frame made it from. */
const lastTurnEdge = carriedLast<TranscriptItem>((item) => item?.kind === 'user' || item?.kind === 'turndone');

const finiteTime = (value: unknown): number | null =>
  typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : null;

const MODEL_SEPARATOR = /[-_/.@]/;

function namesModel(model: string, tokens: readonly string[]): boolean {
  const id = model.toLowerCase();
  return tokens.some((raw) => {
    const token = raw.toLowerCase();
    if (!token) return false;
    let at = id.indexOf(token);
    while (at >= 0) {
      const before = at > 0 ? id[at - 1] : '';
      const after = at + token.length < id.length ? id[at + token.length] : '';
      if ((!before || MODEL_SEPARATOR.test(before)) && (!after || MODEL_SEPARATOR.test(after))) return true;
      at = id.indexOf(token, at + 1);
    }
    return false;
  });
}

const nonEmptyStrings = (raw: unknown): string[] =>
  Array.isArray(raw) ? raw.filter((v): v is string => typeof v === 'string' && v.length > 0) : [];

export function parseQuotaLimitScope(raw: unknown): QuotaLimitScope | undefined {
  if (!raw || typeof raw !== 'object') return undefined;
  const obj = raw as { kind?: unknown; models?: unknown; except?: unknown; scopes?: unknown };
  if (obj.kind === 'account') return { kind: 'account' };
  if (obj.kind === 'all' || obj.kind === 'any') {
    if (!Array.isArray(obj.scopes) || obj.scopes.length === 0) return undefined;
    const scopes: QuotaLimitScope[] = [];
    for (const item of obj.scopes) {
      const parsed = parseQuotaLimitScope(item);
      if (!parsed) return undefined;
      scopes.push(parsed);
    }
    return { kind: obj.kind, scopes };
  }
  if (obj.kind !== 'model') return undefined;
  const models = nonEmptyStrings(obj.models);
  const except = nonEmptyStrings(obj.except);
  if (models.length === 0 && except.length === 0) return undefined;
  return { kind: 'model', ...(models.length ? { models } : {}), ...(except.length ? { except } : {}) };
}

export function quotaScopeCoversModel(scope: QuotaLimitScope | undefined, model: string): boolean {
  if (!scope || scope.kind === 'account') return true;
  if (scope.kind === 'all') return scope.scopes.every((inner) => quotaScopeCoversModel(inner, model));
  if (scope.kind === 'any') return scope.scopes.some((inner) => quotaScopeCoversModel(inner, model));
  const models = scope.models ?? [];
  const except = scope.except ?? [];
  if (models.length === 0 && except.length === 0) return true;
  if (models.length > 0 && except.length > 0) return namesModel(model, models) && !namesModel(model, except);
  if (models.length > 0) return namesModel(model, models);
  return !namesModel(model, except);
}

/** Whether the chat's current route escapes the stop's limit: another provider always does; a
 *  stop of a pinned account is escaped by changing or clearing the pin; a same-provider model
 *  change counts only when the stop recorded a model-scoped limit that does not cover the new
 *  model (unknown or account-scoped stops do not). */
export function quotaRouteSwitchedAway(
  stopped: QuotaFailure,
  chatProvider: string,
  chatModel: string,
  chatAccount = ''
): boolean {
  if (chatProvider && chatProvider !== stopped.quota.provider) return true;
  if (stopped.quota.account && chatAccount !== stopped.quota.account) return true;
  if (!chatModel || (stopped.quota.model && chatModel === stopped.quota.model)) return false;
  return Boolean(stopped.quota.scope) && !quotaScopeCoversModel(stopped.quota.scope, chatModel);
}

/** The failed turndone that ended the transcript on an exhausted provider
 *  quota, when no later turn has begun. */
export function latestQuotaFailure(items: readonly TranscriptItem[], turnKeys: readonly string[]): QuotaFailure | null {
  // The last prompt or turn's end decides: a prompt after the failure began a later turn.
  const index = lastTurnEdge(items);
  const item = items[index];
  if (item?.kind !== 'turndone') return null;
  const quota = item.quota as
    | { provider?: unknown; model?: unknown; resetAt?: unknown; scope?: unknown; hold?: unknown; account?: unknown }
    | null
    | undefined;
  if (String(item.status || '').toLowerCase() !== 'failed' || !quota || typeof quota.provider !== 'string') {
    return null;
  }
  const turnKey = turnKeys[index] || '';
  if (!turnKey) return null;
  // The persisted provider-kind descriptor decides; items without one
  // (older transcripts) are quota stops by their quota metadata alone.
  const descriptor = item.errorKind as { kind?: unknown; resetAt?: unknown } | null | undefined;
  const kind = descriptor && typeof descriptor.kind === 'string' ? descriptor.kind : 'quota_exhausted';
  if (kind !== 'quota_exhausted' && kind !== 'entitlement' && kind !== 'billing') return null;
  const scope = parseQuotaLimitScope(quota.scope);
  const hold = parseQuotaHold(quota.hold);
  return {
    turnKey,
    kind,
    quota: {
      provider: quota.provider,
      model: typeof quota.model === 'string' ? quota.model : '',
      resetAt: finiteTime(quota.resetAt) ?? finiteTime(descriptor?.resetAt),
      ...(scope ? { scope } : {}),
      ...(hold ? { hold } : {}),
      ...(typeof quota.account === 'string' && quota.account ? { account: quota.account } : {}),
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

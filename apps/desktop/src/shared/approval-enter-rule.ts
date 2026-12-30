import type { ToolApprovalDecision } from './contract';

type PermissionScope = { id: string; kind: string; label: string };

const ALWAYS_KINDS = ['allow_always', 'always'];
const ONCE_KINDS = ['allow_once', 'once', 'allow_session', 'session', 'allow_scoped'];

export function permissionChoices(scopes: readonly Record<string, unknown>[]): {
  always: PermissionScope | null;
  once: PermissionScope | null;
} {
  const list = scopes.map((scope) => ({
    id: String(scope.id),
    kind: String(scope.kind || scope.id).toLowerCase(),
    label: String(scope.label || scope.id),
  }));
  const always = list.find((scope) => ALWAYS_KINDS.includes(scope.kind)) ?? null;
  let once: PermissionScope | null = null;
  for (const kind of ONCE_KINDS) {
    once = list.find((scope) => scope.kind === kind) ?? null;
    if (once) break;
  }
  return { always, once };
}

const recordOf = (value: unknown): Record<string, unknown> | null =>
  value && typeof value === 'object' && !Array.isArray(value) ? (value as Record<string, unknown>) : null;

/** A permission request's options, as the card's model reads them (each with an id). */
export function permissionScopesOf(approval: unknown): Record<string, unknown>[] {
  const scopes = recordOf(recordOf(approval)?.permission)?.scopes;
  return (Array.isArray(scopes) ? scopes : [])
    .map(recordOf)
    .filter((scope): scope is Record<string, unknown> => Boolean(scope?.id));
}

/** An outbound call whose effect was read from its command alone (the core's `details.effect`). */
export function approvalEffectUnverified(approval: unknown): boolean {
  const request = recordOf(approval);
  return request?.kind === 'outbound' && recordOf(recordOf(request.outbound)?.details)?.effect === 'unverified';
}

/** An allow that takes a pointer (a click or a tap; Enter and Space never press
 *  it): a payment, a permanent delete, an effect read from a command alone, an Office rollback or recovery discard,
 *  a bot's request for more authority on a connector tool (kind `connector`). */
export function approvalAllowIsPointerOnly(approval: unknown): boolean {
  const request = recordOf(approval);
  if (!request) return false;
  if (request.payment === true || request.kind === 'connector' || approvalEffectUnverified(request)) return true;
  const category = request.kind === 'outbound' ? String(recordOf(request.outbound)?.category || '') : '';
  if (category === 'payment' || category === 'delete') return true;
  const action = String(recordOf(request.args)?.action || '').toLowerCase();
  return String(request.name || '').toLowerCase() === 'office' && (action === 'rollback' || action === 'discard');
}

/** A bare Enter on this PC's card allows the approval once (its 이번만 허용). */
export function approvalEnterAllowsOnce(approval: unknown): boolean {
  const request = recordOf(approval);
  if (!request || approvalAllowIsPointerOnly(request)) return false;
  const kind = String(request.kind || 'approval');
  if (kind === 'permission') return permissionChoices(permissionScopesOf(request)).once !== null;
  if (kind === 'approval' && request.lastingOnly === true) return false;
  return kind === 'approval' || kind === 'outbound';
}

/** What the card sends when a permission request is allowed with this option:
 *  the option's scope id. */
export function permissionAllowDecision(scope: PermissionScope): ToolApprovalDecision {
  return { approved: true, scope: scope.id };
}

/** What the card's own click sends for an Office commit, a payment or a
 *  permanent delete: an allow that says response 'approve'. */
export function approveClickDecision(): ToolApprovalDecision {
  return { approved: true, response: 'approve' };
}

/** The decision the card's 이번만 허용 (the one a bare Enter presses) sends for
 *  this request, so a notification's Allow records the same answer: a
 *  permission's once option as its scope, an Office commit as 'approve', any
 *  other tool or outbound approval bare. Null where Enter does not allow once. */
export function approvalAllowOnceDecision(approval: unknown): ToolApprovalDecision | null {
  const request = recordOf(approval);
  if (!request || !approvalEnterAllowsOnce(request)) return null;
  if (String(request.kind || 'approval') === 'permission') {
    const once = permissionChoices(permissionScopesOf(request)).once;
    return once ? permissionAllowDecision(once) : null;
  }
  const action = String(recordOf(request.args)?.action || '').toLowerCase();
  if (String(request.name || '').toLowerCase() === 'office' && action === 'commit') return approveClickDecision();
  return { approved: true };
}

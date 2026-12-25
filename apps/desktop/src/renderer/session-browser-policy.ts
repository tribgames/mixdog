import type { DesktopBrowserOpenRequest } from '../shared/contract';
import { surfaceOwnerChain, type SurfaceOwnerSources } from '../shared/surface-owner';

export { surfaceOwnerChain, type SurfaceOwnerSources };

export type SessionBrowserPaneOwner = {
  leafId: string;
  sessionId: string | null;
};

type SessionBrowserRevealPlan = {
  leafId: string | null;
};

const text = (value: unknown): string => (typeof value === 'string' ? value.trim() : '');

/** How the owner conversation names a child session: its pool title or tag,
 *  else its catalog title; '' when neither knows it. */
export function surfaceSessionName(sessionId: string, sources: SurfaceOwnerSources): string {
  const row = sources.pool.find((entry) => entry.sessionId === sessionId);
  const session = sources.sessions.find((entry) => entry.id === sessionId);
  return text(row?.title) || text(row?.tag) || text(session?.title);
}

/** Where a session's surface reveals: the nearest conversation of its owner
 *  chain a pane shows (`sessionId` names it), else no pane and the session
 *  itself, parked until one of the chain is shown. Panes are never guessed:
 *  only the chain's own conversations are candidates. */
export function surfaceRevealTarget(
  owners: readonly SessionBrowserPaneOwner[],
  chain: readonly string[],
  focusedLeafId: string
): { leafId: string | null; sessionId: string } {
  for (const sessionId of chain) {
    const { leafId } = browserSurfaceRevealPlan(owners, sessionId, focusedLeafId);
    if (leafId) return { leafId, sessionId };
  }
  return { leafId: null, sessionId: chain[0] ?? '' };
}

export function browserSurfaceRequestShouldReveal(request: DesktopBrowserOpenRequest): boolean {
  return request.hide !== true && request.reveal !== false;
}

/**
 * A foreground Browser Use request reveals beside a visible owner. A hidden
 * owner stays parked until the user returns to it. Duplicate views prefer the
 * focused pane.
 */
export function browserSurfaceRevealPlan(
  owners: readonly SessionBrowserPaneOwner[],
  sessionId: string,
  focusedLeafId: string
): SessionBrowserRevealPlan {
  const matching = owners.filter((owner) => owner.sessionId === sessionId);
  const leafId = matching.find((owner) => owner.leafId === focusedLeafId)?.leafId ?? matching[0]?.leafId ?? null;
  return { leafId };
}

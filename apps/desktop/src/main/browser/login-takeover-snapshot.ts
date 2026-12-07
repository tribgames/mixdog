/** The login takeover (ask_user handoff purpose 'login') a session snapshot
 *  waits on, or null: every other takeover keeps the side panel. */
export function loginTakeoverOf(snapshot: unknown): { id: string; url: string; tab: string } | null {
  const approval = (snapshot as { toolApproval?: Record<string, unknown> | null } | null)?.toolApproval;
  const takeover = approval?.kind === 'takeover' ? (approval.takeover as Record<string, unknown> | null) : null;
  if (takeover?.surface !== 'browser' || takeover.purpose !== 'login' || typeof takeover.url !== 'string') return null;
  return {
    id: String(approval?.id ?? 'takeover'),
    url: takeover.url,
    tab: typeof takeover.tab === 'string' ? takeover.tab : '',
  };
}

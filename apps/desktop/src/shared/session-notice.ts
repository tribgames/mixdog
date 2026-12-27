/** Structured payload carried on session transcript notices and runtime toasts;
 *  `text` stays as the English fallback for the terminal UI and older clients. */
export const SESSION_NOTICE_CODES = [
  'acp-images-not-sent',
  'acp-files-not-sent',
  'acp-mid-turn-summary-failed',
  'acp-overflow-summary-failed',
  'acp-tools-unconnected',
  'acp-session-reopened-summarized',
  'acp-call-refused',
  'acp-call-no-approver',
  'acp-tools-excluded',
  'acp-stopped-early',
  'quota-turn-unresumable',
  'compact-nothing-to-compact',
  'compact-already-scheduled',
  'compact-scheduled',
  'compaction-limit-reached',
  'goal-resume-failed',
  'allow-not-saved',
  'safety-refusal',
  'stop-hook-cannot-continue',
  'stop-hook-limit-reached',
  'stop-hook-no-reason',
  'stop-hook-unattended',
  'tool-schema-excluded',
  'provider-model-substituted',
  'provider-model-redirected',
  'provider-images-not-sent',
  'attachment-not-read',
  'route-switched',
  'route-recovered',
  'mcp-sign-in-started',
  'mcp-signed-out',
  'acp-agent-off',
  'acp-agent-not-installed',
  'acp-agent-version-too-old',
  'acp-agent-signed-out',
  'acp-agent-version-unknown',
  'acp-agent-unsupported',
  'acp-agent-start-failed',
  'acp-agent-waiting',
  'acp-agent-no-models',
  'acp-session-closed-starting',
  'acp-agent-checking',
  'acp-agent-fault',
  'acp-session-closed',
  'acp-nothing-sendable',
  'acp-summary-failed',
  'acp-save-failed',
  'acp-model-unsupported',
  'acp-no-working-folder',
  'acp-prompt-rebuild-failed',
  'heartbeat-breaker-tripped',
  'disk-full-stopped',
  'worktree-setup',
] as const;
export type SessionNoticeCode = (typeof SESSION_NOTICE_CODES)[number];

export interface SessionNotice {
  code: SessionNoticeCode;
  params: Record<string, string>;
  detail?: string;
}

/** A session notice or runtime toast payload with a known code, or null. */
export function readSessionNotice(value: unknown): SessionNotice | null {
  if (!value || typeof value !== 'object') return null;
  const record = value as Record<string, unknown>;
  const code = SESSION_NOTICE_CODES.find((known) => known === record.code);
  if (!code) return null;
  const params: Record<string, string> = {};
  if (record.params && typeof record.params === 'object') {
    for (const [name, param] of Object.entries(record.params as Record<string, unknown>)) {
      if (typeof param === 'string') params[name] = param;
    }
  }
  const detail = typeof record.detail === 'string' && record.detail.trim() ? record.detail.trim() : undefined;
  return detail ? { code, params, detail } : { code, params };
}

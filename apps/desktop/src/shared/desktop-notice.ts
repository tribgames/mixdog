/** Desktop event (service → window) and IPC payload of a raised notice
 *  (src/runtime/shared/desktop-notice-host.mjs); the renderer words it. */
export const DESKTOP_NOTICE_EVENT = 'desktop-notice';

export const DESKTOP_NOTICE_CODES = [
  'provider-sign-in-expired',
  'connector-sign-in-expired',
  'secret-storage-failed',
  'conversation-save-failed',
  'offload-prune-blocked',
  'worktrees-first-cleanup',
  'worktrees-removed-for-space',
  'memory-runtime-preparing',
  'remote-restore-declined',
  'disk-low',
] as const;
export type DesktopNoticeCode = (typeof DESKTOP_NOTICE_CODES)[number];

/** The notices of a condition that lasts: a client that connects later shows them too, until the user puts them away or the
 *  condition ends. */
export const isLastingNotice = (code: unknown): boolean => code === 'disk-low';

/** The volume a low-disk notice is about, as the core's key has it. */
export const diskNoticeVolume = (key: string): string => key.slice('disk-low:'.length);

/** The setting that a volume's low-disk notice was put away now; the core withdraws it everywhere for a day. */
export const diskNoticeDismissal = (volume: string) => ({
  path: 'desktop.diskNoticeDismissedAt',
  value: { volume, at: Date.now() },
});

export interface DesktopNotice {
  /** One condition (e.g. `provider-sign-in:anthropic`): raised once until it changes. */
  key: string;
  code: DesktopNoticeCode;
  params: Record<string, string>;
}

/** A notice with a known code, or null. */
export function readDesktopNotice(value: unknown): DesktopNotice | null {
  if (!value || typeof value !== 'object') return null;
  const record = value as Record<string, unknown>;
  const code = DESKTOP_NOTICE_CODES.find((known) => known === record.code);
  if (!code || typeof record.key !== 'string' || !record.key) return null;
  const params: Record<string, string> = {};
  if (record.params && typeof record.params === 'object') {
    for (const [name, param] of Object.entries(record.params as Record<string, unknown>)) {
      if (typeof param === 'string') params[name] = param;
    }
  }
  return { key: record.key, code, params };
}

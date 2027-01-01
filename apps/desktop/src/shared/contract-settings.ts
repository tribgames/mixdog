// Code Tidy engine status and desktop settings.
import type { BrowserPermissionPolicy } from './browser-permission-policy';
/** Where a Code Tidy engine comes from: a managed download under the tools
 *  dir, a binary the host already provides (PATH/project), or nothing yet. */
export type DesktopTidyEngineSource = 'managed' | 'host' | 'missing';

export interface DesktopTidyEngine {
  id: string;
  /** Display name, e.g. "Biome", "ShellCheck", "PSScriptAnalyzer". */
  title: string;
  languages: string[];
  /** 'format' and/or 'lint'. */
  kind: string[];
  /** Resolved version, '' when unknown or missing. */
  version: string;
  source: DesktopTidyEngineSource;
  /** Tidy can download this engine into the managed tools dir. */
  managed: boolean;
  /** Part of the set the built-in Install provisions. */
  core: boolean;
  /** Ships with a language toolchain; tidy never downloads it. */
  toolchain: boolean;
  /** On-disk size of the installed managed version; absent for host engines. */
  bytes?: number;
  /** How the user can provide a missing engine themselves. */
  installHint?: string;
  /** Missing core engine that the Install/Retry control can download now. */
  installable?: boolean;
  /** Host-module engine whose probe has not answered yet: neither installed
   *  nor known to be missing. */
  probing?: boolean;
}

export type DesktopTidyInstallEngineStatus = 'pending' | 'downloading' | 'installed' | 'present' | 'skipped' | 'failed';

export interface DesktopTidyInstallEngine {
  id: string;
  status: DesktopTidyInstallEngineStatus;
  /** Live download bytes; totalBytes is 0 until the server advertises it. */
  receivedBytes: number;
  totalBytes: number;
  version: string;
  /** On-disk size once installed. */
  bytes: number;
  error?: string;
  installHint?: string;
}

/** One in-memory install job. `active` is false once it finished; the engines
 *  then carry the per-engine outcome the card reports. */
export interface DesktopTidyInstallStatus {
  active: boolean;
  /** 0-99 while running, 100 when finished. */
  percent: number;
  startedAt: number;
  updatedAt: number;
  engines: DesktopTidyInstallEngine[];
}

export interface DesktopTidyEngineStatus {
  /** Managed engine root, `<pluginData>/tools`. */
  toolsDir: string;
  /** Engine ids the built-in Install provisions. */
  core: string[];
  engines: DesktopTidyEngine[];
  /** Some engine's host probe is still pending; ask again shortly. */
  probing?: boolean;
  /** Null until this runtime has run an install. */
  installing: DesktopTidyInstallStatus | null;
}

export const NOTIFICATION_VOLUME_DEFAULT = 100;
export const NOTIFICATION_VOLUME_MAX = 400;

/** Settings → Bots: how many bot-to-bot handoffs in a row a chain may make before it asks the user. */
export const BOT_HANDOFF_LIMIT_DEFAULT = 10;
export const BOT_HANDOFF_LIMIT_MIN = 1;
export const BOT_HANDOFF_LIMIT_MAX = 20;

/** Settings → General → Sessions: days without conversation before a session
 *  is archived, and days archived before it is deleted. 0 is Never. */
export const SESSION_AUTO_ARCHIVE_DAY_CHOICES = [0, 1, 7, 14, 30, 90] as const;
export const SESSION_AUTO_DELETE_DAY_CHOICES = [0, 7, 30, 90] as const;
export const SESSION_AUTO_ARCHIVE_DAYS_DEFAULT = 7;
export const SESSION_AUTO_DELETE_DAYS_DEFAULT = 30;
export const SESSION_AUTO_DELETE_CHECKPOINTS_DEFAULT = true;
export type SessionRetentionSettingKey = 'sessionAutoArchiveDays' | 'sessionAutoDeleteDays';

export function isSessionRetentionSettingKey(value: unknown): value is SessionRetentionSettingKey {
  return value === 'sessionAutoArchiveDays' || value === 'sessionAutoDeleteDays';
}

/** One of the day choices offered for `key`. */
export function isSessionRetentionDays(key: SessionRetentionSettingKey, value: unknown): value is number {
  const choices: readonly number[] =
    key === 'sessionAutoArchiveDays' ? SESSION_AUTO_ARCHIVE_DAY_CHOICES : SESSION_AUTO_DELETE_DAY_CHOICES;
  return typeof value === 'number' && choices.includes(value);
}

export type DesktopSettingKey =
  | 'autoClear'
  | 'autoCompact'
  | 'keepAwake'
  | 'runInBackground'
  | 'sessionAutoDeleteCheckpoints'
  | 'usagePinned'
  | 'usageRailShortLong'
  | 'usageAccountsExpanded'
  | 'usageRailPercent'
  | 'usageRailSlotsThree'
  | 'usageRailSlotsAll'
  | 'computerControl'
  | 'computerObserveOnly'
  | 'browserControl'
  | 'browserAutoSignIn'
  | 'browserHidDevices'
  | 'saveChatLogins'
  | 'autoCleanupFinished'
  | 'botIdlePrecompute'
  | 'computerInstalled'
  | 'browserInstalled';

export interface DesktopSettings {
  autoClear: boolean;
  autoCompact: boolean;
  /** Desktop-only: hold a power-save blocker while agents are working. */
  keepAwake: boolean;
  /** Desktop-only: closing the window hides it (tray on Windows/Linux, Dock
   *  on macOS) instead of quitting, so the in-app hosts keep serving. */
  runInBackground: boolean;
  /** Desktop-only (Windows): notification sound volume in percent,
   *  0..NOTIFICATION_VOLUME_MAX. Default NOTIFICATION_VOLUME_DEFAULT. */
  notificationVolume: number;
  /** BOT_HANDOFF_LIMIT_MIN..BOT_HANDOFF_LIMIT_MAX; default BOT_HANDOFF_LIMIT_DEFAULT. */
  botHandoffLimit: number;
  /** Settings → Bots: a resting bot chat has its compaction summary written ahead. Default on; until the switch is
   *  used it shows a `compaction.idlePrecompute` the user set by hand. */
  botIdlePrecompute: boolean;
  /** Archive a session after this many days without conversation (0 = never).
   *  One of SESSION_AUTO_ARCHIVE_DAY_CHOICES; default SESSION_AUTO_ARCHIVE_DAYS_DEFAULT. */
  sessionAutoArchiveDays: number;
  /** Delete an archived session this many days after its archive (0 = never).
   *  One of SESSION_AUTO_DELETE_DAY_CHOICES; default SESSION_AUTO_DELETE_DAYS_DEFAULT. */
  sessionAutoDeleteDays: number;
  /** Delete stored checkpoints when automatic session deletion removes a session.
   *  Optional for backward compatibility when absent; default SESSION_AUTO_DELETE_CHECKPOINTS_DEFAULT. */
  sessionAutoDeleteCheckpoints?: boolean;
  /** Activity-rail usage pin mode, shared by desktop and remote surfaces. */
  usagePinned: boolean;
  /** Pinned rail rings: false = the longest period only (default), true = the
   *  shortest plus the longest period as two rings. */
  usageRailShortLong: boolean;
  /** Usage panel and rail show every account of a multi-account provider. */
  usageAccountsExpanded: boolean;
  /** Pinned rail shows the longest period's usage as a figure under each bar. */
  usageRailPercent: boolean;
  /** Rail slot limit with expanded accounts: three on, else five; All overrides. */
  usageRailSlotsThree: boolean;
  usageRailSlotsAll: boolean;
  /** Opt-in: expose the agent `computer` tool that controls the local desktop
   *  (Windows). Default off — full-PC control is high risk. */
  computerControl: boolean;
  /** Computer Use observes only: screen, UI, and clipboard reads stay
   *  available while every input action is refused. Default off. */
  computerObserveOnly: boolean;
  /** Opt-in: expose the agent `browser` tool over the in-app browser bridge.
   *  Default off; the browser pane itself stays available either way. */
  browserControl: boolean;
  /** Browser Use signs in by itself with a saved login for the page's exact
   *  origin (once per site per turn; 2FA/CAPTCHA go to the user). Default on. */
  browserAutoSignIn: boolean;
  /** Opt-in: a site in the built-in browser may ask to connect a HID device;
   *  a person picks the one device in the pane. Default off (refused). */
  browserHidDevices: boolean;
  /** Site permissions in the built-in browser: a default per kind and
   *  per-site exceptions. Changed with `setBrowserPermissions`. */
  browserPermissions: BrowserPermissionPolicy;
  /** Save a login typed into a chat input card to the vault (설정 › 인증 관리).
   *  Default on; it is the input card's save default. */
  saveChatLogins: boolean;
  /** Settings → General: finished background commands and settled agents leave
   *  the status bar once their result is delivered. Default on; off keeps them
   *  until the user clears them. */
  autoCleanupFinished: boolean;
  /** Extensions → Built-in install markers: the card presents Install first
   *  and only shows its toggle after activation. A profile that already had
   *  the control on is treated as installed (grandfathered). */
  computerInstalled: boolean;
  browserInstalled: boolean;
}

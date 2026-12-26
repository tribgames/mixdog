import type { DesktopSettingKey, SessionRetentionSettingKey } from './contract-settings';

/** Adding a Desktop setting requires a setup route or an explicit handoff.
 * Record<DesktopSettingKey, …> makes forgotten settings a typecheck failure. */
export const DESKTOP_SETUP_SETTING_ACTIONS: Record<
  DesktopSettingKey | 'notificationVolume' | 'botHandoffLimit' | 'browserPermissions' | SessionRetentionSettingKey,
  string
> = {
  // How far bots may chain work among themselves is a person's to change (Settings → Bots); setup can only read it.
  botHandoffLimit: 'status',
  // The bots' switch is a person's to change (Settings → Bots); setup can only read it.
  botIdlePrecompute: 'status',
  // Site permissions are a person's to change (Settings → Browser); setup can only read them.
  browserPermissions: 'status',
  autoCleanupFinished: 'set_desktop_settings',
  notificationVolume: 'set_desktop_settings',
  sessionAutoArchiveDays: 'set_desktop_settings',
  sessionAutoDeleteDays: 'set_desktop_settings',
  sessionAutoDeleteCheckpoints: 'set_desktop_settings',
  autoClear: 'set_autoclear',
  autoCompact: 'set_compaction',
  keepAwake: 'set_desktop_settings',
  runInBackground: 'set_desktop_settings',
  usagePinned: 'set_desktop_settings',
  usageRailShortLong: 'set_desktop_settings',
  usageAccountsExpanded: 'set_desktop_settings',
  usageRailPercent: 'set_desktop_settings',
  usageRailSlotsThree: 'set_desktop_settings',
  usageRailSlotsAll: 'set_desktop_settings',
  computerObserveOnly: 'set_desktop_settings',
  browserAutoSignIn: 'set_desktop_settings',
  browserHidDevices: 'set_desktop_settings',
  saveChatLogins: 'set_desktop_settings',
  computerControl: 'set_builtin_enabled',
  browserControl: 'set_builtin_enabled',
  computerInstalled: 'install_builtin',
  browserInstalled: 'install_builtin',
};

/** User choices kept outside the Desktop settings record, with the setup action that writes each. */
export const SETUP_PREFERENCE_ACTIONS = {
  dictationVocabulary: 'set_dictation_vocabulary',
  notificationScope: 'set_notification_preferences',
  notificationEvents: 'set_notification_preferences',
  notificationQuietHours: 'set_notification_preferences',
  nextMessageSuggestion: 'set_appearance',
  replyStyle: 'set_appearance',
  startScreen: 'set_appearance',
  sessionTabs: 'set_appearance',
  terminalScrollback: 'set_appearance',
  mainRouteAccount: 'set_route',
  agentRouteAccount: 'set_agent_route',
  accountUsageCap: 'set_provider_account',
  userOnlySkills: 'set_disabled_skills',
} as const;

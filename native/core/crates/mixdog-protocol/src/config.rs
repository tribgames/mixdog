//! Config paths of the one `Config` actor over `mixdog-config.json` (DS §3).
//! A path is dot-separated (`desktop.zoom`, `notifications.devices.<deviceId>`).

use std::collections::BTreeMap;

use serde::Deserialize;
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(transparent)]
pub struct ConfigPath(pub String);

/// How a `config/value/write` edit applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum ConfigWriteMode {
    /// Replace the value (default).
    Replace,
    /// Write only when the path holds no value; the compare is inside the write transaction.
    InitializeIfMissing,
    /// `notifications.devices.<id>` only: the value is a partial record merged onto the stored one, `events` and `quietHours` key by key; a device with none stored starts from the default record.
    MergePatch,
    /// As `mergePatch`, but a device with none stored starts from the phone-app default (bot chats only).
    MergePatchBots,
    /// `notifications.overrides` only: the value is `{target, setting}`; the target's entry is replaced, or removed when the mode is `inherit`, and expired mutes are dropped.
    SetConversation,
}

/// Config paths that replace former wire operations and Electron-profile
/// files (DS §3, SPEC §4.11, DS §16 D1). Key schemas of the remaining
/// subtrees are owned by WP-CONFIG through this crate.
pub mod keys {
    pub const QUOTA_AUTO_RESUME: &str = "quotaAutoResume";
    pub const DESKTOP: &str = "desktop";
    pub const DESKTOP_ACTIVITY_RAIL_PINS: &str = "desktop.activityRailPins";
    /// Every activity rail item's section, place and visibility; written with the pins, under their revision.
    pub const DESKTOP_ACTIVITY_RAIL_LAYOUT: &str = "desktop.activityRailLayout";
    pub const DESKTOP_NOTIFICATION_VOLUME: &str = "desktop.notificationVolume";
    pub const DESKTOP_ZOOM: &str = "desktop.zoom";
    pub const DESKTOP_BROWSER_PERMISSIONS: &str = "desktop.browserPermissions";
    pub const DESKTOP_SESSION_AUTO_ARCHIVE_DAYS: &str = "desktop.sessionAutoArchiveDays";
    pub const DESKTOP_SESSION_AUTO_DELETE_DAYS: &str = "desktop.sessionAutoDeleteDays";
    pub const DESKTOP_SESSION_AUTO_DELETE_CHECKPOINTS: &str = "desktop.sessionAutoDeleteCheckpoints";
    pub const DESKTOP_MARKDOWN_DEFAULT_VIEW: &str = "desktop.editor.markdownDefaultView";
    pub const DESKTOP_REPLY_STYLE: &str = "desktop.replyStyle";
    /// What Claude 5.5 and later send while they work: `summary` of their reasoning (default) or their progress `notes`.
    pub const DESKTOP_CLAUDE_THINKING: &str = "desktop.claudeThinking";
    pub const DESKTOP_RETENTION_STATE: &str = "desktop.retentionState";
    /// When the low-disk notice was last put away on any device (epoch ms).
    pub const DESKTOP_DISK_NOTICE_DISMISSED_AT: &str = "desktop.diskNoticeDismissedAt";
    /// The person answered the question on taking part in the shared statistics, or put it off, on any device.
    pub const DESKTOP_STATS_ASKED: &str = "desktop.statsAsked";
    /// The highest version of the app whose news were seen on any device; a write only raises it.
    pub const DESKTOP_RELEASE_SEEN: &str = "desktop.releaseSeen";
    pub const DESKTOP_UNCLASSIFIED_WORKSPACE_ROOT: &str = "desktop.unclassifiedWorkspaceRoot";
    /// Value type `NotificationPreferences`.
    pub const NOTIFICATIONS: &str = "notifications";
    pub const AGENTS_GREETED: &str = "agents.greeted";
    pub const REMOTE_ACTIVATED_AT: &str = "remote.activatedAt";
    pub const REMOTE_ENABLED: &str = "remote.enabled";
    pub const TOOL_POLICY: &str = "toolPolicy";
    pub const ONBOARDING: &str = "onboarding";
    pub const TERMINAL_PROFILES: &str = "terminal.profiles";
}

/// The desktop's own state files that live as config keys here: the file the desktop kept in Node and the key it migrates to. The
/// desktop profile migration plans each file into its key, and the settings-change signature leaves each key out, because the Node
/// daemon's stored settings never held them (`ALL` is the one list both read).
pub mod desktop_files {
    use super::keys;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct DesktopConfigFile {
        pub file: &'static str,
        pub key: &'static str,
    }

    pub const AGENT_GREETINGS: DesktopConfigFile = DesktopConfigFile { file: "agent-greetings.json", key: keys::AGENTS_GREETED };
    pub const NOTIFICATION_PREFERENCES: DesktopConfigFile = DesktopConfigFile { file: "notification-preferences.json", key: keys::NOTIFICATIONS };
    pub const SESSION_AUTO_RETENTION: DesktopConfigFile = DesktopConfigFile { file: "session-auto-retention.json", key: keys::DESKTOP_RETENTION_STATE };
    pub const REMOTE_ACTIVATED: DesktopConfigFile = DesktopConfigFile { file: "remote-activated.json", key: keys::REMOTE_ACTIVATED_AT };

    pub const ALL: [DesktopConfigFile; 4] = [AGENT_GREETINGS, NOTIFICATION_PREFERENCES, SESSION_AUTO_RETENTION, REMOTE_ACTIVATED];
}

// ---- `notifications` (the storage half of `notification-preferences.ts`, issue #221) ----
// A missing or invalid field reads as its default, as the Node loader does.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum NotificationScope {
    All,
    Bots,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum NotificationQuietDays {
    Every,
    Weekdays,
    Weekends,
}

/// Which kinds of event notify.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase", default)]
pub struct NotificationEvents {
    pub finished: bool,
    pub question: bool,
    pub approval: bool,
    pub error: bool,
}

impl Default for NotificationEvents {
    fn default() -> Self {
        Self { finished: true, question: true, approval: true, error: false }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase", default)]
pub struct NotificationQuietHours {
    pub enabled: bool,
    /// `HH:MM` on the PC's local clock; an end at or before the start spans midnight.
    pub start: String,
    pub end: String,
    pub days: NotificationQuietDays,
    /// Questions and approvals still notify inside quiet hours.
    pub allow_waiting: bool,
}

impl Default for NotificationQuietHours {
    fn default() -> Self {
        Self { enabled: false, start: "23:00".into(), end: "08:00".into(), days: NotificationQuietDays::Every, allow_waiting: false }
    }
}

/// One device's preferences (this PC under device id `pc`, a paired device under its client id).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase", default)]
pub struct NotificationDevicePreferences {
    pub scope: NotificationScope,
    pub events: NotificationEvents,
    /// Final answers and errors of turns a schedule or webhook started.
    pub automatic_runs: bool,
    pub quiet_hours: NotificationQuietHours,
    /// Paired devices: wait while this PC has recent user input.
    pub hold_while_desktop_active: bool,
    /// This PC: flash the taskbar.
    pub taskbar_flash: bool,
}

impl Default for NotificationDevicePreferences {
    fn default() -> Self {
        Self {
            scope: NotificationScope::All,
            events: NotificationEvents::default(),
            automatic_runs: true,
            quiet_hours: NotificationQuietHours::default(),
            hold_while_desktop_active: true,
            taskbar_flash: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum NotificationTargetKind {
    Session,
    Agent,
    Room,
}

/// What a conversation override is attached to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct NotificationTarget {
    pub kind: NotificationTargetKind,
    /// 1–200 of `[A-Za-z0-9_.:-]`.
    pub id: String,
}

/// An override in force; "inherit" is the absence of an entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(tag = "mode", rename_all = "camelCase")]
pub enum ConversationNotificationSetting {
    /// Notifies whatever the device scope says (quiet hours still apply).
    Always,
    /// `until`: epoch ms, or `null` for no end.
    Muted {
        #[cfg_attr(feature = "codegen", ts(type = "number | null"))]
        until: Option<i64>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ConversationNotificationOverride {
    pub target: NotificationTarget,
    pub setting: ConversationNotificationSetting,
}

/// The value of config key `notifications`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase", default)]
pub struct NotificationPreferences {
    /// When the store was first written: devices paired before it keep today's behaviour.
    #[cfg_attr(feature = "codegen", ts(type = "number"))]
    pub migrated_at: i64,
    /// By device id.
    pub devices: BTreeMap<String, NotificationDevicePreferences>,
    pub overrides: Vec<ConversationNotificationOverride>,
}

//! The real `AudienceSource`: who hears a notification, read at the moment it is decided. Each paired
//! device's preferences come from the config store, its foreground state from the live relay
//! legs, this PC's idle time and notification support from the host.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_app_protocol::v2::host::HostNotificationStatus;
use mixdog_core_api::host::{HostCapability, HostChannel};
use mixdog_core_api::ids::Method;
use mixdog_protocol::ConfigWriteMode;
use mixdog_protocol::config::{ConversationNotificationOverride, ConversationNotificationSetting, NotificationDevicePreferences, NotificationTargetKind};
use serde_json::Value;
use serde_json::json;

use super::decision::{ConversationOverride, DESKTOP_ACTIVE_WINDOW_SECONDS, DevicePreferences, OverrideSetting, PreferencesView, TargetKind};
use super::engine::{Audience, HostConnection, PairedDevice};
use super::service::AudienceSource;
use mixdog_core_config::config::Config;
use mixdog_core_config::config::ConfigEdit;
pub use mixdog_core_config::config::PairedClient;
use mixdog_core_config::config::unstored_device;

const STATUS: Method = Method("host/notification/status");
/// The one desktop host; its toast goes to whichever connection claimed the role.
const HOST_CONNECTION: &str = "host";
/// This PC's device id in the preferences (`NOTIFICATION_PC_DEVICE_ID`).
const PC_DEVICE: &str = "pc";

/// The live side of the remote runtime.
pub trait Presence: Send + Sync {
    /// Paired credentials that are not awaiting removal.
    fn paired(&self) -> Vec<PairedClient>;
    /// Whether that device shows `thread_id` right now (`isClientForeground`).
    fn client_shows(&self, client_id: &str, thread_id: &str) -> bool;
    /// Whether the desktop window is focused, visible and painting `thread_id`
    /// (`isSessionOnScreen`).
    fn host_shows(&self, thread_id: &str) -> bool;
}

/// The stored notification preferences (`notification-preferences.ts`).
#[async_trait]
pub trait Preferences: Send + Sync {
    /// This PC's preferences, or the default.
    fn pc(&self) -> NotificationDevicePreferences;
    /// A device's stored entry; `None` when it has none.
    fn stored_device(&self, client_id: &str) -> Option<NotificationDevicePreferences>;
    /// When the store was first written.
    fn migrated_at(&self) -> i64;
    /// The overrides still in force.
    fn overrides(&self) -> Vec<ConversationNotificationOverride>;
    /// Writes a device's resolved default if it still has no entry (`resolveDevice`), so a later
    /// `migratedAt` rewrite cannot change it.
    async fn remember_device(&self, client_id: &str, prefs: &NotificationDevicePreferences);
    /// Writes, in one change, the default of each listed device that still has no entry (Node's `store.devices`,
    /// notification-preferences.ts `withDefaults`), and answers the stored document (`notifications`) after it.
    async fn pin_defaults(&self, defaults: Vec<(String, NotificationDevicePreferences)>) -> Value;
}

#[async_trait]
impl Preferences for Config {
    async fn pin_defaults(&self, defaults: Vec<(String, NotificationDevicePreferences)>) -> Value {
        // A config path cannot name an id with a dot in it; paired credential ids have none.
        let edits: Vec<ConfigEdit> = defaults
            .into_iter()
            .filter(|(id, _)| !id.contains('.') && self.stored_device(id).is_none())
            .map(|(id, prefs)| ConfigEdit {
                path: format!("notifications.devices.{id}"),
                value: serde_json::to_value(prefs).expect("config types serialize"),
                mode: ConfigWriteMode::InitializeIfMissing,
            })
            .collect();
        // A failed write leaves the computed defaults in force for this answer, as Node's state answered them.
        if !edits.is_empty() {
            let _ = self.batch_write(&edits).await;
        }
        self.get("notifications").unwrap_or(Value::Null)
    }

    fn pc(&self) -> NotificationDevicePreferences {
        self.notification_device(PC_DEVICE)
    }

    fn stored_device(&self, client_id: &str) -> Option<NotificationDevicePreferences> {
        self.stored_notification_device(client_id)
    }

    fn migrated_at(&self) -> i64 {
        self.notifications_migrated_at()
    }

    fn overrides(&self) -> Vec<ConversationNotificationOverride> {
        self.notification_overrides()
    }

    async fn remember_device(&self, client_id: &str, prefs: &NotificationDevicePreferences) {
        // A config path cannot name an id with a dot in it; paired credential ids have none.
        if client_id.contains('.') {
            return;
        }
        let value = serde_json::to_value(prefs).expect("config types serialize");
        // A failed write leaves the computed default in force for this notification.
        let _ = self.write(&format!("notifications.devices.{client_id}"), value, ConfigWriteMode::InitializeIfMissing).await;
    }
}

/// Both sides use the same wire names, so the typed forms convert through their JSON.
fn decision_prefs(prefs: &NotificationDevicePreferences) -> DevicePreferences {
    serde_json::from_value(serde_json::to_value(prefs).expect("config types serialize")).expect("the decision's preferences read the config's shape")
}

fn decision_override(entry: &ConversationNotificationOverride) -> ConversationOverride {
    ConversationOverride {
        kind: match entry.target.kind {
            NotificationTargetKind::Session => TargetKind::Session,
            NotificationTargetKind::Agent => TargetKind::Agent,
            NotificationTargetKind::Room => TargetKind::Room,
        },
        id: entry.target.id.clone(),
        setting: match entry.setting {
            ConversationNotificationSetting::Always => OverrideSetting::Always,
            ConversationNotificationSetting::Muted { until } => OverrideSetting::Muted { until },
        },
    }
}

/// This PC's own preferences and the conversation overrides, as the decision reads them (a server's sessions notify by the same rules).
pub fn pc_view(preferences: &dyn Preferences) -> PreferencesView {
    PreferencesView { preferences: decision_prefs(&preferences.pc()), overrides: preferences.overrides().iter().map(decision_override).collect() }
}

pub struct LiveAudience {
    preferences: Arc<dyn Preferences>,
    presence: Arc<dyn Presence>,
    host: Arc<dyn HostChannel>,
}

impl LiveAudience {
    pub fn new(preferences: Arc<dyn Preferences>, presence: Arc<dyn Presence>, host: Arc<dyn HostChannel>) -> Self {
        Self { preferences, presence, host }
    }

    /// A device's preferences: its stored entry, else the default its kind and pairing time give
    /// it (`devicePreferencesIn`). A phone app paired at or after the store was first written
    /// starts with bot chats only. A default resolved from a pairing record is written once.
    async fn device_prefs(&self, client: &PairedClient) -> NotificationDevicePreferences {
        if let Some(stored) = self.preferences.stored_device(&client.id) {
            return stored;
        }
        let resolved = unstored_device(Some(client), self.preferences.migrated_at());
        if client.paired_at.is_some() {
            self.preferences.remember_device(&client.id, &resolved).await;
        }
        resolved
    }

    /// The paired devices whose unpair is not queued, as the roster says right now.
    pub fn paired(&self) -> Vec<PairedClient> {
        self.presence.paired()
    }

    /// Whether this PC shows notifications (a missing or failing host: not).
    pub async fn pc_supported(&self) -> bool {
        self.host_status().await.is_some_and(|status| status.supported)
    }

    /// `None` when there is no host to ask, or it cannot show notifications.
    async fn host_status(&self) -> Option<HostNotificationStatus> {
        let answer = self.host.request(HostCapability::Notifications, STATUS, json!({})).await.ok()?;
        serde_json::from_value(answer).ok()
    }
}

#[async_trait]
impl AudienceSource for LiveAudience {
    /// Node's `notificationPreferencesState` (notification-center.ts:76-105) for a client that lists the devices itself: whether
    /// the host shows notifications (a missing or failing host: not), after this PC and every paired device without stored
    /// preferences got its default written (a phone app paired at or after the store was first written: bot chats only).
    async fn settings(&self) -> Value {
        let supported = self.pc_supported().await;
        let migrated_at = self.preferences.migrated_at();
        let mut defaults = vec![(PC_DEVICE.to_owned(), NotificationDevicePreferences::default())];
        for client in self.presence.paired() {
            let resolved = unstored_device(Some(&client), migrated_at);
            defaults.push((client.id, resolved));
        }
        json!({ "supported": supported, "notifications": self.preferences.pin_defaults(defaults).await })
    }

    async fn audience(&self, thread_id: &str) -> Audience {
        let overrides: Vec<ConversationOverride> = self.preferences.overrides().iter().map(decision_override).collect();
        let view = |preferences| PreferencesView { preferences, overrides: overrides.clone() };
        let status = self.host_status().await;
        let hosts = match &status {
            Some(status) if status.supported => vec![HostConnection {
                connection_id: HOST_CONNECTION.into(),
                foreground_thread: self.presence.host_shows(thread_id).then(|| thread_id.to_owned()),
            }],
            _ => Vec::new(),
        };
        // `idleSeconds !== null && idleSeconds < DESKTOP_ACTIVE_WINDOW_SECONDS`
        let desktop_active = status.and_then(|status| status.idle_seconds).is_some_and(|idle| idle < DESKTOP_ACTIVE_WINDOW_SECONDS as f64);
        let mut devices = Vec::new();
        for client in self.presence.paired() {
            devices.push(PairedDevice {
                view: view(decision_prefs(&self.device_prefs(&client).await)),
                foreground_thread: self.presence.client_shows(&client.id, thread_id).then(|| thread_id.to_owned()),
                device_id: client.id,
            });
        }
        Audience { pc: view(decision_prefs(&self.preferences.pc())), hosts, devices, desktop_active }
    }
}

//! The preferences the setup tool writes as plain settings because they grant no access: the dictation vocabulary and the
//! notification choices of a device that is already paired (which conversations, what to notify, quiet hours). Reads write
//! nothing; a notification write touches the named device only, its pairing checked at the moment of the write. Pairing a
//! device, notification permission and the push subscription stay in the UI.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_config::config::Config;
use mixdog_core_config::config::PairedClient;
use mixdog_core_ports::ports::setup_actions::SetupActions;
use mixdog_core_ports::ports::setup_actions::SetupCall;
use mixdog_protocol::config::NotificationDevicePreferences;
use mixdog_tools::orch::util::PortError;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::domain_settings::DomainCalls;
use super::domain_settings::refused;
use super::invalid;
use super::settings::clean;
use super::status::StatusReader;

const ACTIONS: &[&str] = &["set_dictation_vocabulary", "set_notification_preferences"];

/// This PC's id in the notification preferences.
const PC_DEVICE: &str = "pc";
const SCOPES: [&str; 3] = ["all", "bots", "off"];
const EVENTS: [&str; 4] = ["finished", "question", "approval", "error"];
const QUIET_DAYS: [&str; 3] = ["every", "weekdays", "weekends"];
/// The fields a notification write may name; the rest of a device's record stays the person's.
const SETTABLE: [&str; 6] = ["scope", "events", "quietHours", "automaticRuns", "taskbarFlash", "holdWhileDesktopActive"];

const DEVICE_HANDOFF: &str = "Pairing a device is done in Settings → Connection; letting a device show notifications (its permission and push \
     subscription) is done on that device in Settings → Notifications.";

/// The live side of Settings → Notifications.
#[async_trait]
pub trait NotificationDevices: Send + Sync {
    /// The paired devices whose unpair is not queued, as the pairing records say at the moment of the call.
    fn paired(&self) -> Vec<PairedClient>;
    /// Whether this PC shows OS notifications.
    async fn pc_supported(&self) -> bool;
}

pub struct PreferenceSetup {
    domains: Arc<dyn DomainCalls>,
    config: Config,
    devices: Arc<dyn NotificationDevices>,
}

/// One device a notification preference can be written for: this PC or a paired device whose unpair is not queued.
struct Device {
    id: String,
    name: String,
    can_notify: bool,
    pairing: Option<PairedClient>,
}

impl Device {
    fn view(&self) -> Value {
        json!({ "id": self.id, "name": self.name, "canNotify": self.can_notify })
    }
}

fn record(preferences: &NotificationDevicePreferences) -> Value {
    serde_json::to_value(preferences).expect("config types serialize")
}

fn settable(record: &Value) -> Value {
    Value::Object(SETTABLE.iter().filter_map(|key| record.get(*key).map(|value| ((*key).to_owned(), value.clone()))).collect())
}

/// `HH:MM`, 00:00 to 23:59.
fn clock(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 5
        && b[2] == b':'
        && b[..2].iter().chain(&b[3..]).all(u8::is_ascii_digit)
        && text[..2].parse::<u8>().is_ok_and(|hours| hours < 24)
        && text[3..].parse::<u8>().is_ok_and(|minutes| minutes < 60)
}

fn vocabulary_terms(args: &Value) -> Result<Vec<String>, PortError> {
    args.get("vocabulary")
        .and_then(Value::as_array)
        .and_then(|items| items.iter().map(|item| item.as_str().map(str::to_owned)).collect::<Option<Vec<_>>>())
        .ok_or_else(|| {
            invalid("vocabulary", "vocabulary must be an array of strings, one term per entry, top priority first (blank entries are dropped; [] clears it)")
        })
}

/// The voice status's `vocabulary`: the saved terms and which of them the dictation hint carries.
pub(super) fn vocabulary_of(status: &Value) -> Value {
    status.get("vocabulary").cloned().unwrap_or_else(|| json!({ "terms": [], "used": [], "dropped": [] }))
}

fn object_patch<'a>(value: &'a Value, field: &str, accepts: &str) -> Result<&'a Map<String, Value>, PortError> {
    value.as_object().filter(|fields| !fields.is_empty()).ok_or_else(|| invalid(field, format!("{field} must be an object with at least one of {accepts}")))
}

/// The patch of `notifications`: only the settable fields, each within the values the Settings page offers that device.
fn notification_patch<'a>(args: &'a Value, id: &str) -> Result<&'a Map<String, Value>, PortError> {
    let patch = object_patch(args.get("notifications").unwrap_or(&Value::Null), "notifications", &SETTABLE.join(", "))?;
    for (key, value) in patch {
        match key.as_str() {
            "scope" => {
                if !value.as_str().is_some_and(|scope| SCOPES.contains(&scope)) {
                    return Err(invalid("notifications.scope", "notifications.scope must be one of all (every conversation), bots (bot chats only), off"));
                }
            }
            "events" => {
                for (event, on) in object_patch(value, "notifications.events", "finished, question, approval, error")? {
                    if !EVENTS.contains(&event.as_str()) || !on.is_boolean() {
                        return Err(invalid("notifications.events", "notifications.events takes finished, question, approval and error, each true or false"));
                    }
                }
            }
            "quietHours" => {
                for (field, held) in object_patch(value, "notifications.quietHours", "enabled, start, end, days, allowWaiting")? {
                    let ok = match field.as_str() {
                        "enabled" | "allowWaiting" => held.is_boolean(),
                        "start" | "end" => held.as_str().is_some_and(clock),
                        "days" => held.as_str().is_some_and(|days| QUIET_DAYS.contains(&days)),
                        _ => false,
                    };
                    if !ok {
                        return Err(invalid(
                            "notifications.quietHours",
                            "notifications.quietHours takes enabled and allowWaiting (true or false), start and end (24-hour \"HH:MM\", 00:00 to 23:59) and days (every, weekdays, weekends)",
                        ));
                    }
                }
            }
            "taskbarFlash" if id != PC_DEVICE => {
                return Err(invalid("notifications.taskbarFlash", "notifications.taskbarFlash is this PC's setting (name \"pc\")"));
            }
            "holdWhileDesktopActive" if id == PC_DEVICE => {
                return Err(invalid("notifications.holdWhileDesktopActive", "notifications.holdWhileDesktopActive is a paired device's setting"));
            }
            "automaticRuns" | "taskbarFlash" | "holdWhileDesktopActive" => {
                if !value.is_boolean() {
                    return Err(invalid("notifications", format!("notifications.{key} must be true or false")));
                }
            }
            other => {
                return Err(invalid("notifications", format!("notifications.{other} cannot be set by setup: only {}", SETTABLE.join(", "))));
            }
        }
    }
    Ok(patch)
}

/// The named fields of `patch` as `record` held them (`events` and `quietHours` key by key).
fn previous(record: &Value, patch: &Map<String, Value>) -> Value {
    let mut out = Map::new();
    for (key, value) in patch {
        let held = record.get(key).cloned().unwrap_or(Value::Null);
        let shown = match value {
            Value::Object(fields) => Value::Object(fields.keys().map(|name| (name.clone(), held.get(name).cloned().unwrap_or(Value::Null))).collect()),
            _ => held,
        };
        out.insert(key.clone(), shown);
    }
    Value::Object(out)
}

impl PreferenceSetup {
    pub fn new(domains: Arc<dyn DomainCalls>, config: Config, devices: Arc<dyn NotificationDevices>) -> Self {
        Self { domains, config, devices }
    }

    async fn call(&self, method: &'static str, params: Value) -> Result<Value, PortError> {
        self.domains.call(method, params).await.map_err(refused)
    }

    async fn set_vocabulary(&self, args: &Value) -> Result<Value, PortError> {
        let terms = vocabulary_terms(args)?;
        let before = self.call("voice/getVoiceStatus", json!({})).await?;
        let after = self.call("voice/setVoiceVocabulary", json!({ "terms": terms })).await?;
        Ok(json!({ "previous": { "vocabulary": vocabulary_of(&before) }, "vocabulary": vocabulary_of(&after) }))
    }

    /// This PC and the paired devices as Settings → Notifications lists them: the roster gives the devices, the remote section
    /// only their names and push registrations. Nothing is written.
    async fn devices(&self) -> Result<Vec<Device>, PortError> {
        let remote = self.call("remoteAccess/state", json!({})).await?;
        let registered: Vec<&str> = remote.get("pushRegistered").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
        let clients: &[Value] = remote.get("clients").and_then(Value::as_array).map_or(&[], Vec::as_slice);
        let mut devices = vec![Device { id: PC_DEVICE.into(), name: "This PC".into(), can_notify: self.devices.pc_supported().await, pairing: None }];
        for client in self.devices.paired() {
            let row = clients.iter().find(|row| row.get("id").and_then(Value::as_str) == Some(client.id.as_str()));
            let named = |key: &str| clean(row.and_then(|row| row.get(key)));
            let name = [named("alias"), named("name")].into_iter().find(|name| !name.is_empty()).unwrap_or_else(|| client.id.clone());
            devices.push(Device { can_notify: registered.contains(&client.id.as_str()), id: client.id.clone(), name, pairing: Some(client) });
        }
        Ok(devices)
    }

    async fn set_notifications(&self, args: &Value) -> Result<Value, PortError> {
        let id = clean(args.get("name"));
        if id.is_empty() {
            return Err(invalid("name", "name is the device id: \"pc\" for this PC, or a paired device id from status notifications"));
        }
        let patch = notification_patch(args, &id)?;
        let devices = self.devices().await?;
        let roster = self.devices.clone();
        let written = self
            .config
            .set_notification_device(&id, Value::Object(patch.clone()), move || roster.paired())
            .await
            .map_err(|error| PortError::Failed { capability: "setup".into(), message: format!("the notification preferences were not saved: {error}") })?;
        let Some((before, after)) = written else {
            return Err(PortError::Failed {
                capability: "setup".into(),
                message: format!("{id} is not a device paired with this PC (status notifications lists them); nothing was changed. {DEVICE_HANDOFF}"),
            });
        };
        let device = devices.iter().find(|device| device.id == id).map_or_else(|| json!({ "id": id, "name": id, "canNotify": false }), Device::view);
        let mut out = json!({
            "scope": "device",
            "device": device,
            "previous": previous(&record(&before), patch),
            "notifications": settable(&record(&after)),
        });
        if out["device"]["canNotify"] != Value::Bool(true) {
            out["note"] = Value::String(format!("Saved, but this device cannot show notifications yet. {DEVICE_HANDOFF}"));
        }
        Ok(out)
    }
}

#[async_trait]
impl SetupActions for PreferenceSetup {
    fn actions(&self) -> &'static [&'static str] {
        ACTIONS
    }

    async fn run(&self, call: &SetupCall<'_>) -> Result<Value, PortError> {
        match call.action {
            "set_dictation_vocabulary" => self.set_vocabulary(call.args).await,
            "set_notification_preferences" => self.set_notifications(call.args).await,
            other => Err(PortError::Unavailable { capability: format!("setup.{other}"), message: format!("setup {other} is not a preference write") }),
        }
    }
}

#[async_trait]
impl StatusReader for PreferenceSetup {
    fn domains(&self) -> &'static [&'static str] {
        &["notifications"]
    }

    async fn read(&self, _domain: &str, _detail: bool, _thread: &ThreadId) -> Result<Value, PortError> {
        let devices = self.devices().await?;
        let supported = devices[0].can_notify;
        let rows: Vec<Value> = devices
            .iter()
            .map(|device| {
                let mut row = device.view();
                row["preferences"] = settable(&record(&self.config.notification_device_for(&device.id, device.pairing.as_ref())));
                row
            })
            .collect();
        Ok(json!({ "supported": supported, "devices": rows, "handoff": DEVICE_HANDOFF }))
    }
}

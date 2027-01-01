//! The plain preference writes (dictation vocabulary, a paired device's notification choices), their status read-back, the
//! saved Main route's pinned account and the capabilities table. The notification preferences are read from and written to a
//! real config document.

use mixdog_core_config::config::PairedClient;
use serde_json::Value;
use serde_json::json;

use super::*;

/// The voice and remote methods the preference writes call; any other method (`notify/state` writes every listed device's
/// default) fails the test.
struct Domains {
    terms: Mutex<Vec<String>>,
    devices: Arc<Devices>,
}

impl Domains {
    fn new(devices: &Arc<Devices>) -> Arc<Self> {
        Arc::new(Self { terms: Mutex::new(vec!["Mixdog".into()]), devices: devices.clone() })
    }

    fn voice(&self) -> Value {
        let terms = self.terms.lock().unwrap().clone();
        json!({ "enabled": true, "installed": true, "vocabulary": { "terms": terms, "used": terms, "dropped": [] } })
    }
}

#[async_trait]
impl DomainCalls for Domains {
    async fn call(&self, method: &'static str, params: Value) -> Result<Value, CoreError> {
        Ok(match method {
            "config/getToolModuleSettings" | "config/getOutputStyle" | "config/getProfile" => json!({}),
            "voice/getVoiceStatus" => self.voice(),
            "voice/setVoiceVocabulary" => {
                let terms = params["terms"].as_array().unwrap().iter().map(|t| t.as_str().unwrap().trim().to_owned()).filter(|t| !t.is_empty()).collect();
                *self.terms.lock().unwrap() = terms;
                self.voice()
            }
            "remoteAccess/state" => {
                let listed = json!({
                    "info": { "relayBrowserUrl": "credential-canary" },
                    "clients": [
                        { "id": "phone1", "name": "Galaxy · Mixdog App", "alias": "My phone" },
                        { "id": "laptop", "name": "Laptop · Chrome" },
                        { "id": "gone", "name": "Old laptop", "pendingRemoval": true },
                    ],
                    "pushRegistered": ["phone1"],
                });
                // An unpair queued once the listing was answered, before the write.
                if self.devices.unpair_after_listing.lock().unwrap().take().is_some() {
                    self.devices.paired.lock().unwrap().retain(|client| client.id != "phone1");
                }
                listed
            }
            other => panic!("unexpected method {other}"),
        })
    }
}

/// The roster: a phone app paired after the store's stamp (bot chats only by default) and a laptop browser.
struct Devices {
    paired: Mutex<Vec<PairedClient>>,
    unpair_after_listing: Mutex<Option<()>>,
}

impl Devices {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            paired: Mutex::new(vec![
                PairedClient { id: "phone1".into(), phone_app: true, paired_at: Some(200) },
                PairedClient { id: "laptop".into(), phone_app: false, paired_at: Some(50) },
            ]),
            unpair_after_listing: Mutex::default(),
        })
    }
}

#[async_trait]
impl NotificationDevices for Devices {
    fn paired(&self) -> Vec<PairedClient> {
        self.paired.lock().unwrap().clone()
    }
    async fn pc_supported(&self) -> bool {
        false
    }
}

struct NoBridges;

impl FeatureActivity for NoBridges {
    fn active(&self, _: &str) -> bool {
        false
    }
}

/// The stored document: stamped at 100, the laptop's record holding one field only (written before the other fields existed).
fn stored_notifications() -> Value {
    json!({ "migratedAt": 100, "devices": { "laptop": { "events": { "finished": false } } } })
}

async fn service(dir: &Path, domains: &Arc<Domains>, devices: &Arc<Devices>) -> (SetupService, Config) {
    let world = Arc::new(World::default());
    *world.caller.lock().unwrap() = "human".into();
    let document = json!({ "agent": {}, "desktop": { "zoom": 1 }, "notifications": stored_notifications() });
    let (service, config, _) = settings_service(dir, document, &world, false).await;
    let preferences = Arc::new(PreferenceSetup::new(domains.clone(), config.clone(), devices.clone()));
    let features = Arc::new(FeatureStatus::new(domains.clone(), Settings::new(config.clone(), Arc::new(NoEffects), Arc::new(|_| None)), Arc::new(NoBridges)));
    (service.with_actions(preferences.clone()).with_status(preferences).with_status(features), config)
}

async fn setup() -> (tempfile::TempDir, SetupService, Config, Arc<Devices>, Arc<Domains>) {
    let dir = tempfile::tempdir().unwrap();
    let devices = Devices::new();
    let domains = Domains::new(&devices);
    let (service, config) = service(dir.path(), &domains, &devices).await;
    (dir, service, config, devices, domains)
}

#[tokio::test]
async fn a_paired_devices_notification_choices_change_only_the_named_fields_of_that_device_and_read_back() {
    let (_dir, service, config, _, _) = setup().await;
    let patch = json!({ "scope": "off", "events": { "error": true, "approval": false }, "quietHours": { "enabled": true, "start": "22:30" } });
    let saved = settings_call(&service, &json!({ "action": "set_notification_preferences", "name": "phone1", "notifications": patch })).await.unwrap();
    assert_eq!(saved["saved"], true);
    assert_eq!(saved["scope"], "device");
    assert_eq!(saved["appliesTo"], applies_to("set_notification_preferences"));
    assert_eq!(saved["device"], json!({ "id": "phone1", "name": "My phone", "canNotify": true }));
    assert_eq!(
        saved["previous"],
        json!({ "scope": "bots", "events": { "error": false, "approval": true }, "quietHours": { "enabled": false, "start": "23:00" } })
    );
    assert_eq!(saved["notifications"]["scope"], "off");
    assert_eq!(saved["notifications"]["events"], json!({ "finished": true, "question": true, "approval": false, "error": true }));
    assert_eq!(saved["notifications"]["quietHours"]["start"], "22:30");
    assert_eq!(saved["notifications"]["quietHours"]["end"], "08:00");
    assert!(saved.get("note").is_none());
    let devices = config.get("notifications.devices").unwrap();
    let written: Vec<&String> = devices.as_object().unwrap().keys().collect();
    assert_eq!(written, ["laptop", "phone1"], "no other device's record is written");
    assert_eq!(devices["laptop"], stored_notifications()["devices"]["laptop"]);

    let status = settings_call(&service, &json!({ "action": "status", "domain": "notifications" })).await.unwrap();
    assert_eq!(status["devices"][1]["preferences"], saved["notifications"]);

    // A stored record missing the named field answers its default as the previous value.
    let laptop =
        settings_call(&service, &json!({ "action": "set_notification_preferences", "name": "laptop", "notifications": { "events": { "question": false } } }))
            .await
            .unwrap();
    assert_eq!(laptop["previous"], json!({ "events": { "question": true } }));
    assert_eq!(laptop["notifications"]["events"], json!({ "finished": false, "question": false, "approval": true, "error": false }));

    // This PC cannot show notifications here: saved, with where to turn them on.
    let pc = settings_call(&service, &json!({ "action": "set_notification_preferences", "name": "pc", "notifications": { "scope": "bots" } })).await.unwrap();
    assert!(pc["note"].as_str().unwrap().contains("Settings → Notifications"), "{pc}");
    assert_eq!(pc["previous"], json!({ "scope": "all" }));
}

#[tokio::test]
async fn a_notification_write_for_an_unpaired_device_or_a_value_out_of_range_is_refused_before_anything_is_written() {
    let (_dir, service, config, _, _) = setup().await;
    let call = |name: &str, notifications: Value| json!({ "action": "set_notification_preferences", "name": name, "notifications": notifications });
    for (args, wanted) in [
        (call("tablet", json!({ "scope": "off" })), "Settings → Connection"),
        (call("gone", json!({ "scope": "off" })), "Settings → Connection"),
        (call("phone1", json!({ "scope": "everyone" })), "all (every conversation), bots (bot chats only), off"),
        (call("phone1", json!({ "events": { "typing": true } })), "finished, question, approval and error, each true or false"),
        (call("phone1", json!({ "quietHours": { "start": "25:00" } })), "00:00 to 23:59"),
        (call("phone1", json!({ "quietHours": { "days": "sundays" } })), "every, weekdays, weekends"),
        (call("phone1", json!({ "taskbarFlash": false })), "this PC's setting"),
        (call("pc", json!({ "holdWhileDesktopActive": false })), "a paired device's setting"),
        (call("phone1", json!({ "overrides": [] })), "cannot be set by setup"),
        (call("phone1", json!({})), "at least one of scope, events, quietHours"),
        (call("", json!({ "scope": "off" })), "\"pc\" for this PC"),
    ] {
        let refused = settings_call(&service, &args).await.unwrap_err();
        assert!(refused.contains(wanted), "{args}: {refused}");
    }
    assert_eq!(config.get("notifications").unwrap(), stored_notifications(), "a refused request writes no device's record");
}

#[tokio::test]
async fn an_unpair_queued_after_the_device_list_was_read_refuses_the_write() {
    let (_dir, service, config, devices, _) = setup().await;
    *devices.unpair_after_listing.lock().unwrap() = Some(());
    let args = json!({ "action": "set_notification_preferences", "name": "phone1", "notifications": { "scope": "all" } });
    let refused = settings_call(&service, &args).await.unwrap_err();
    assert!(refused.contains("not a device paired with this PC"), "{refused}");
    assert_eq!(config.get("notifications").unwrap(), stored_notifications(), "nothing is written for the unpaired device");
}

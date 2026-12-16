//! The one-time defaults separation of the `desktop` section: Node's `DesktopSettingsStore.separateDefaults`
//! (`apps/desktop/src/main/settings-store.ts`), which the desktop app ran in its own process at app-ready.
//! The daemon is the only config writer from K1 on, so it runs the pass: a config whose `desktop` section has no
//! `defaultsSeparationVersion` marker is copied to `<data>/backups/defaults-separation-<timestamp>[-n]/mixdog-config.json`
//! (the pre-image as `JSON.stringify(…, null, 2)`, not the file's bytes), loses the toggles equal to their default, the dead
//! keys `zoomFactor` and `git` and a pin list that was ever the default, and takes the marker. It is a pass of its own,
//! after the core pass of `separation.rs` (two backups when both change something), as in Node where the daemon had
//! separated the file long before the window asked.

use std::path::Path;

use serde_json::Value;

use super::Applied;
use super::Config;
use super::ConfigError;
use super::Doc;
use super::Shared;
use super::canonical;
use super::separation::DEFAULTS_VERSION_INT;
use super::separation::DEFAULTS_VERSION_KEY;
use super::separation::claim_backup_dir;
use mixdog_rt::DurabilityIo;
use mixdog_rt::InLane;

/// `DEFAULTS_SEPARATION_MARKER` / `DEFAULTS_SEPARATION_VERSION`.
const MARKER: &str = "defaultsSeparationVersion";
const VERSION: i64 = 2;
/// `DESKTOP_FLAG_DEFAULTS`: the code defaults of the user-facing toggles; storage holds only a value that differs.
/// The install markers are system state and have none.
const FLAG_DEFAULTS: [(&str, bool); 14] = [
    ("keepAwake", true),
    ("runInBackground", true),
    ("usagePinned", true),
    ("usageRailShortLong", false),
    ("usageAccountsExpanded", false),
    ("usageRailPercent", false),
    ("usageRailSlotsThree", false),
    ("usageRailSlotsAll", false),
    ("computerControl", false),
    ("computerObserveOnly", false),
    ("browserControl", false),
    ("browserAutoSignIn", true),
    ("browserHidDevices", false),
    ("saveChatLogins", true),
];
/// `HISTORICAL_ACTIVITY_RAIL_PINS`: every activity-rail default list ever shipped (order matters).
const HISTORICAL_ACTIVITY_RAIL_PINS: [&[&str]; 3] = [
    &["sessions", "agents", "schedules", "workflows", "projects"],
    &["sessions", "agents", "schedules", "workflows", "projects", "extensions"],
    &["sessions", "agents", "schedules", "workflows", "projects", "extensions", "skills"],
];

/// `record(value)`: a copy of a plain object, `{}` for anything else.
fn record(value: Option<&Value>) -> Doc {
    value.and_then(Value::as_object).cloned().unwrap_or_default()
}

/// Version 1 already separated the desktop flags.
fn marked(desktop: &Doc) -> bool {
    desktop.get(MARKER).and_then(Value::as_f64).is_some_and(|version| version >= 1.0)
}

pub(super) fn preserve_retention(doc: &mut Doc) {
    let Some(desktop) = doc.get_mut("desktop").and_then(Value::as_object_mut) else { return };
    if desktop.get(MARKER).and_then(Value::as_f64) == Some(1.0) {
        // The old writer omitted 90 even when explicitly chosen. Materialize it before any edit can remove the new default.
        desktop.entry("sessionAutoDeleteDays").or_insert(Value::from(90));
        desktop.insert(MARKER.into(), Value::from(VERSION));
    }
}

/// The config with its `desktop` section separated (the updater of `separateDefaults`).
fn separate(current: &Doc) -> Doc {
    let mut next = current.clone();
    super::ensure_section(&mut next, "desktop");
    let desktop = next["desktop"].as_object_mut().expect("ensured desktop section");
    for (key, default) in FLAG_DEFAULTS {
        if desktop.get(key) == Some(&Value::Bool(default)) {
            desktop.shift_remove(key);
        }
    }
    desktop.shift_remove("zoomFactor");
    desktop.shift_remove("git");
    let historical = match record(desktop.get("activityRailPins")).get("pins") {
        Some(Value::Array(pins)) => {
            HISTORICAL_ACTIVITY_RAIL_PINS.iter().any(|list| pins.len() == list.len() && pins.iter().zip(list.iter()).all(|(pin, id)| pin.as_str() == Some(*id)))
        }
        _ => false,
    };
    if historical {
        desktop.shift_remove("activityRailPins");
    }
    desktop.insert(MARKER.into(), Value::from(VERSION));
    next
}

/// `readAllForRmW()` with `stripGeneratedMarker`: the file as it is now, `{}` when there is none.
fn read_preimage(path: &Path) -> Result<Doc, ConfigError> {
    let Some(bytes) = mixdog_statefile::read_content(path)? else { return Ok(Doc::new()) };
    match mixdog_statefile::parse_json_text(&bytes) {
        Ok(Value::Object(mut doc)) => {
            doc.shift_remove("_generated");
            Ok(doc)
        }
        Ok(_) => Err(ConfigError::Parse("the top level is not an object".into())),
        Err(error) => Err(ConfigError::Parse(error.to_string())),
    }
}

impl Shared {
    /// `separateDefaults` under the config transaction. The gate, the backup and the update read the file itself, as
    /// Node's read-modify-write does (not the canonical document in memory), so the copy is the pre-image Node saved.
    /// With `stamp`, the boot's notification stamp ([`Config::stamp_notifications`]) goes into the same write.
    fn separate_desktop_on(&self, lane: &InLane<DurabilityIo>, now_ms: i64, stamp: Option<i64>) -> Result<(bool, Applied), ConfigError> {
        let mut raised = super::lock(&self.writer);
        let data_dir = self.path.parent().unwrap_or_else(|| Path::new(""));
        // Node's pass is `updateConfig`: under the file's lock, from what `readAllForRmW` settles on, snapshotted by the guard.
        let written = self.guard.locked(lane, |baseline| {
            // An intact (or absent) file is the pre-image as it is on disk, not the canonical document of the baseline.
            let preimage = if baseline.forced { baseline.doc } else { read_preimage(&self.path)? };
            if marked(&record(preimage.get("desktop"))) {
                return Ok(None);
            }
            // An empty pre-image holds no setting to restore: it takes no backup.
            if !preimage.is_empty() {
                let dir = claim_backup_dir(lane, data_dir, now_ms)?;
                let opts = mixdog_statefile::Opts::default();
                let bytes = mixdog_statefile::json_bytes(&Value::Object(preimage.clone()), &opts);
                mixdog_statefile::write_file_stepped(lane, &dir.join("mixdog-config.json"), &bytes, &opts).map_err(ConfigError::Publish)?;
            }
            // `writeAll`: a save writes the canonical document; a file with nothing in it is born current.
            let mut next = separate(&preimage);
            if let Some(at) = stamp {
                super::stamp_notifications_in(&mut next, at);
            }
            if preimage.is_empty() && !next.contains_key(DEFAULTS_VERSION_KEY) {
                next.insert(DEFAULTS_VERSION_KEY.into(), Value::from(DEFAULTS_VERSION_INT));
            }
            let next = canonical::canonicalize(next);
            super::require_allow_all_actions_confirmation(super::allow_all_actions_enabled(&preimage), &next, false)?;
            self.guard.write(lane, &next, "post-config-write")?;
            Ok(Some(next))
        })?;
        let Some(next) = written else { return Ok((false, Applied::default())) };
        let current = self.doc.load_full();
        Ok((true, self.install(&mut raised, &current, next)))
    }
}

impl Config {
    /// `DesktopSettingsStore.separateDefaults(dataDir, now)`: run once per file (the marker is the gate); whether it ran.
    /// `now_ms` names the backup folder.
    pub async fn separate_desktop_defaults(&self, now_ms: i64) -> Result<bool, ConfigError> {
        self.separate_desktop_defaults_stamping(now_ms, None).await
    }

    /// [`Self::separate_desktop_defaults`] at boot: a pass that writes also carries the notification stamp of `stamp_ms`, so a
    /// new profile's config is written once, not once per pass.
    pub async fn separate_desktop_defaults_stamping(&self, now_ms: i64, stamp_ms: Option<i64>) -> Result<bool, ConfigError> {
        let shared = self.shared.clone();
        let (ran, _) = super::on_lane(self.lanes.write, move |lane| shared.separate_desktop_on(lane, now_ms, stamp_ms)).await??;
        Ok(ran)
    }
}

#[cfg(test)]
mod tests;

//! `diagnose` (`observation/inspect.ts` `diagnoseComputer`): the report of the windows, accessibility, OCR, input observation and,
//! where the desktop serves them, the displays, on every platform; a Linux session adds the probed capabilities as permissions.

use mixdog_core_api::domain::computer::ComputerError;
use mixdog_core_api::domain::tool::ToolPart;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::computer_backend::ProcessComputerBackend;
use super::computer_command::text;
use super::computer_gnome;
use super::computer_linux;

/// `ACCESSIBILITY_GUIDANCE` and `SCREEN_RECORDING_GUIDANCE` (`shared/permissions.ts`).
const ACCESSIBILITY_GUIDANCE: &str = "macOS Accessibility is not granted to Mixdog; allow Mixdog in System Settings > Privacy & Security > Accessibility";
const SCREEN_RECORDING_GUIDANCE: &str = "macOS Screen Recording is not granted to Mixdog; allow Mixdog in System Settings > Privacy & Security > Screen & System Audio Recording, then quit and reopen Mixdog (a grant made while Mixdog runs applies only after it restarts)";

/// `accessibilityBlocked` and `screenCaptureBlocked` (`MACOS_GRANT_REQUIRED`): a grant the system says is still to be given.
fn grant_required(permissions: &Value, key: &str) -> bool {
    matches!(permissions.get(key).and_then(Value::as_str), Some("not-determined" | "denied" | "restricted"))
}

/// The report with the guidance a missing macOS grant earns (`diagnoseIssues`): Accessibility names the grant in place of the
/// accessibility probe's own restatement of it, Screen Recording follows the other issues.
fn name_missing_grants(report: &mut Value, permissions: &Value) {
    let Some(mut issues) = report.get("issues").and_then(Value::as_array).cloned() else { return };
    if grant_required(permissions, "accessibility") {
        let restated = report
            .pointer("/capabilities/semantic_accessibility")
            .filter(|probe| probe.get("available") == Some(&json!(false)))
            .map(|probe| probe.get("reason").and_then(Value::as_str).filter(|reason| !reason.is_empty()).unwrap_or("accessibility unavailable").to_owned());
        match restated.and_then(|reason| issues.iter().position(|issue| issue.as_str() == Some(reason.as_str()))) {
            Some(at) => issues[at] = json!(ACCESSIBILITY_GUIDANCE),
            None => {
                let at =
                    issues.iter().position(|issue| issue.as_str().is_some_and(|text| text.starts_with("OCR language is unavailable"))).unwrap_or(issues.len());
                issues.insert(at, json!(ACCESSIBILITY_GUIDANCE));
            }
        }
    }
    if grant_required(permissions, "screen_capture") {
        issues.push(json!(SCREEN_RECORDING_GUIDANCE));
    }
    report["issues"] = Value::Array(issues);
}

/// `host/computer/permissions`: the grants as the desktop reads them, in the report's own field names (`ComputerPermissions`).
fn grants(answer: &Value) -> Option<Value> {
    let word = |key: &str| answer.get(key).and_then(Value::as_str).map(|word| json!(word));
    let mut grants = serde_json::Map::new();
    grants.insert("screen_capture".into(), word("screenCapture")?);
    grants.insert("accessibility".into(), word("accessibility")?);
    grants.insert("input".into(), word("input")?);
    if let Some(linux) = answer.get("linux").filter(|linux| !linux.is_null()) {
        grants.insert("linux".into(), linux.clone());
    }
    Some(Value::Object(grants))
}

/// Node's `process.platform` of the machine this process runs on.
fn platform() -> &'static str {
    match std::env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        other => other,
    }
}

impl ProcessComputerBackend {
    /// Every command of the host starts with a read of the windows through its arrivals worker; the answer is not used here.
    async fn peek_arrivals(&self, cancel: &CancellationToken) -> Result<(), ComputerError> {
        match self.host_read("window_snapshot", Vec::new(), Some(computer_gnome::ARRIVALS_SESSION_ID), cancel).await {
            Err(ComputerError::Cancelled) => Err(ComputerError::Cancelled),
            _ => Ok(()),
        }
    }

    /// `diagnose`: each probe answers in place, a failure is a finding and never an error out of the call (`diagnose-probes.ts`).
    async fn platform_facts(&self, cancel: &CancellationToken) -> Result<(&'static str, Option<Value>, Option<Value>), ComputerError> {
        match &self.linux {
            Some(linux) => {
                let readiness = computer_linux::probe(self.manager.clone(), (linux.env)()).await;
                let displays = self.ask_desktop("host/computer/displays", json!({}), cancel).await?;
                Ok(("linux", Some(computer_gnome::linux_permissions(&readiness)), Some(displays)))
            }
            // Where a desktop serves Computer its displays and the grants it reads are reported; a run without one leaves them out.
            None => {
                let displays = self.ask_desktop("host/computer/displays", json!({}), cancel).await;
                let permissions = self.ask_desktop("host/computer/permissions", json!({}), cancel).await;
                if matches!(displays, Err(ComputerError::Cancelled)) || matches!(permissions, Err(ComputerError::Cancelled)) {
                    return Err(ComputerError::Cancelled);
                }
                Ok((platform(), permissions.ok().as_ref().and_then(grants), displays.ok()))
            }
        }
    }

    pub(super) async fn diagnose(&self, command: &Map<String, Value>, cancel: &CancellationToken) -> Result<Vec<ToolPart>, ComputerError> {
        self.peek_arrivals(cancel).await?;
        let probe = |outcome: Result<Map<String, Value>, ComputerError>| match outcome {
            Err(ComputerError::Cancelled) => Err(ComputerError::Cancelled),
            Err(ComputerError::Failed { message, .. }) => Ok(Err(message)),
            Err(other) => Ok(Err(format!("{other:?}"))),
            Ok(result) => Ok(Ok(result)),
        };
        let windows = match self.host_read("list_windows", Vec::new(), None, cancel).await {
            Ok(result) => Some(computer_gnome::window_rows(&result)),
            Err(ComputerError::Cancelled) => return Err(ComputerError::Cancelled),
            Err(_) => None,
        };
        let requested = text(command, "window_id").to_owned();
        let target = computer_gnome::diagnosis_target(windows.as_deref(), &requested);
        let accessibility = match target {
            Some(target) => Some(probe(self.host_read("accessibility_probe", vec![("window_id", json!(target.id))], None, cancel).await)?),
            None => None,
        };
        let ocr_language = command.get("ocr_language").and_then(Value::as_str);
        // Node always names the language, null when none was asked (`diagnose-probes.ts` `probeOcr`).
        let ocr_extra = vec![("ocr_language", json!(ocr_language))];
        let ocr = probe(self.host_read("ocr_status", ocr_extra, None, cancel).await)?;
        let input = probe(self.host_read("input_idle_state", Vec::new(), None, cancel).await)?;
        let (platform, permissions, displays) = self.platform_facts(cancel).await?;
        let report = computer_gnome::Diagnosis {
            platform,
            requested_window_id: &requested,
            ocr_language,
            windows,
            accessibility,
            ocr,
            input,
            displays: displays.as_ref(),
            permissions,
            observe_only: self.observe_only(),
        };
        let mut shown = computer_gnome::diagnose_text(&report);
        if let Some(permissions) = report.permissions.as_ref().filter(|_| self.linux.is_none())
            && let Ok(mut parsed) = serde_json::from_str::<Value>(&shown)
        {
            name_missing_grants(&mut parsed, permissions);
            shown = parsed.to_string();
        }
        Ok(vec![ToolPart::Text(shown)])
    }
}

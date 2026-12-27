//! OCR, clipboard, application launch and the app lists.

use super::windows::effect;
use super::{Host, Res};
use crate::obj;
use crate::platform::{AppEntry, WindowInfo};
use crate::protocol::{Obj, Req};
use base64::Engine;
use serde_json::{Value, json};

/// The installed catalogue runs to hundreds of entries, so a listing answers
/// a query and otherwise only says how much more is there
/// (MAX_INSTALLED_APP_MATCHES, input/targeting.ts:17).
const MAX_INSTALLED_APP_MATCHES: usize = 40;

/// File names the system opener owns. On Windows they are the shell's
/// (Find-InstalledApp, runtime-window.ps1:125-126): "control.exe" once
/// matched the catalogue id of FanControl.exe and launched the wrong program.
const OPENER_SUFFIXES: &[&str] =
    if cfg!(windows) { &[".exe", ".com", ".bat", ".cmd", ".msc", ".cpl", ".lnk"] } else { &[".app", ".desktop", ".sh", ".exe", ".bin"] };

/// A bare name can mean a catalogue entry; a path, URL, or executable file
/// name belongs to the system opener.
fn names_catalogue_entry(target: &str) -> bool {
    let lower = target.to_lowercase();
    let scheme = target.split_once(':').is_some_and(|(scheme, _)| {
        !scheme.is_empty()
            && scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
    });
    // A packaged AppId (`Family!App`) is activated as given, never looked up
    // (Do-Launch, runtime-window.ps1:152-155).
    !(target.contains('!') || target.contains('/') || target.contains('\\') || scheme || OPENER_SUFFIXES.iter().any(|ext| lower.ends_with(ext)))
}

fn matches_like(value: &str, query: &str) -> bool {
    value.to_lowercase().contains(&query.to_lowercase())
}

/// An entry the system activates by its id instead of starting an executable.
fn packaged(app: &AppEntry) -> bool {
    app.app_id.contains('!')
}

fn find_catalogue_entry<'a>(installed: &'a [AppEntry], target: &str) -> Res<Option<&'a AppEntry>> {
    // PowerShell `-eq`: one case-insensitive equality, Unicode included.
    let wanted = target.to_lowercase();
    let mut found: Vec<&AppEntry> = installed.iter().filter(|app| app.name.to_lowercase() == wanted).collect();
    if found.is_empty() {
        found = installed.iter().filter(|app| matches_like(&app.name, target) || matches_like(&app.app_id, target)).collect();
    }
    if found.len() > 1 {
        let mut packaged_apps = found.iter().filter(|app| packaged(app));
        if let (Some(only), None) = (packaged_apps.next(), packaged_apps.next()) {
            return Ok(Some(only));
        }
        let names: Vec<&str> = found.iter().take(6).map(|app| app.name.as_str()).collect();
        return Err(format!("launch failed [ambiguous_app/0] for '{target}': {} installed apps match ({})", found.len(), names.join(", ")));
    }
    Ok(found.first().copied())
}

/// The running apps: windows grouped per app process, focused apps first,
/// then by name (windowsGroupedByApp, input/targeting.ts:36-82).
fn running_apps(windows: &[WindowInfo]) -> Vec<Value> {
    struct Group<'a> {
        name: &'a str,
        key: String,
        pid: i64,
        focused: bool,
        minimized: bool,
        windows: Vec<Value>,
    }
    let mut groups: Vec<Group> = Vec::new();
    for window in windows {
        let key = window.app.to_lowercase();
        let at = groups.iter().position(|group| group.pid == window.pid && group.key == key).unwrap_or_else(|| {
            groups.push(Group { name: &window.app, key, pid: window.pid, focused: false, minimized: true, windows: Vec::new() });
            groups.len() - 1
        });
        let group = &mut groups[at];
        group.focused |= window.focused;
        group.minimized &= window.minimized;
        group.windows.push(json!({
            "window_id": window.id(),
            "title": window.title,
            "class_name": window.class_name,
            "minimized": window.minimized,
            "maximized": window.maximized,
        }));
    }
    // A stable sort: apps that compare equal keep the window order.
    groups.sort_by(|left, right| right.focused.cmp(&left.focused).then_with(|| left.key.cmp(&right.key)));
    groups
        .into_iter()
        .map(|group| {
            let window_count = group.windows.len();
            json!({
                "name": group.name,
                "pid": group.pid,
                "focused": group.focused,
                "minimized": group.minimized,
                "windows": group.windows,
                "window_count": window_count,
            })
        })
        .collect()
}

/// What list kind=apps answers (listComputerApps, input/targeting.ts:151-170):
/// with a query the installed matches, capped; without one only their total.
fn apps_payload(apps: Vec<Value>, query: &str, installed: &[Value], total: usize) -> Value {
    if query.trim().is_empty() {
        return json!({ "apps": apps, "installed_total": total });
    }
    json!({
        "apps": apps,
        "installed": &installed[..installed.len().min(MAX_INSTALLED_APP_MATCHES)],
        "installed_matched": installed.len(),
        "installed_total": total,
    })
}

impl Host {
    pub(super) fn ocr_image(&self, req: &Req) -> Res<Obj> {
        let encoded = req.text("image_base64");
        if encoded.trim().is_empty() {
            return Err("ocr_image requires image_base64".into());
        }
        let maximum = req.int("max_ocr_words").unwrap_or(300);
        if !(1..=1000).contains(&maximum) {
            return Err("max_ocr_words must be 1..1000".into());
        }
        let image = base64::engine::general_purpose::STANDARD
            .decode(encoded.trim())
            .map_err(|error| format!("ocr_image: image_base64 is not valid base64 ({error})"))?;
        match self.desktop.ocr(&image, req.text("ocr_language").trim(), maximum as usize)? {
            Value::Object(result) => Ok(result),
            _ => Err("ocr_image: recognizer returned no result".into()),
        }
    }

    pub(super) fn ocr_status(&self, req: &Req) -> Obj {
        match self.desktop.ocr_status(req.text("ocr_language").trim()) {
            Value::Object(status) => status,
            _ => obj! { "text" => "OCR readiness", "available" => false },
        }
    }

    pub(super) fn clipboard_read(&self) -> Res<Obj> {
        let mut text = crate::a11y::hide(&self.desktop.clipboard_read()?);
        if text.is_empty() {
            return Ok(obj! { "text" => "Clipboard is empty or not text." });
        }
        if text.chars().count() > 30_000 {
            text = text.chars().take(30_000).collect::<String>() + "... (truncated)";
        }
        Ok(obj! { "text" => text })
    }

    pub(super) fn clipboard_write(&self, req: &Req) -> Res<Obj> {
        self.authorize_current(0)?;
        let text = req.text("text");
        let verified = self.desktop.clipboard_write(&text)?;
        let message = if text.is_empty() { "cleared clipboard".to_string() } else { format!("clipboard set: {} chars", text.chars().count()) };
        Ok(self.action_result("clipboard_write", "clipboard", effect(verified), verified, &message, None, "background", None))
    }

    fn find_installed_app(&self, target: &str) -> Res<Option<AppEntry>> {
        if !names_catalogue_entry(target) {
            return Ok(None);
        }
        let installed = self.desktop.installed_apps().unwrap_or_default();
        Ok(find_catalogue_entry(&installed, target)?.cloned())
    }

    pub(super) fn launch(&self, req: &Req) -> Res<Obj> {
        let target = req.text("app");
        if target.trim().is_empty() {
            return Err("launch requires app".into());
        }
        self.authorize_current(0)?;
        let app = self.find_installed_app(&target)?;
        let launched = self.desktop.launch(&target, app.as_ref())?;
        let mut result = self.action_result("launch", launched.route, "unverifiable", false, &format!("launched {target}"), None, "background", None);
        if !launched.app_id.is_empty() {
            result.insert("app_id".into(), json!(launched.app_id));
        }
        if launched.pid > 0 {
            result.insert("pid".into(), json!(launched.pid));
            if !launched.app_hint.is_empty() {
                result.insert("app_hint".into(), json!(launched.app_hint));
            }
        }
        Ok(result)
    }

    /// The catalogue rows `query` matches (all of them without one), the
    /// catalogue's size, and why it could not be read.
    fn installed_rows(&self, query: &str) -> (Vec<Value>, usize, Option<String>) {
        let (apps, error) = match self.desktop.installed_apps() {
            Ok(apps) => (apps, None),
            Err(error) => (Vec::new(), Some(error)),
        };
        let rows = apps
            .iter()
            .filter(|app| query.trim().is_empty() || matches_like(&app.name, query) || matches_like(&app.app_id, query))
            .map(|app| json!({ "name": app.name, "app_id": app.app_id, "packaged": packaged(app) }))
            .collect();
        (rows, apps.len(), error)
    }

    pub(super) fn list_installed_apps(&self, req: &Req) -> Res<Obj> {
        let (rows, total, error) = self.installed_rows(&req.text("query"));
        let mut payload = json!({ "installed": rows, "matched": rows.len(), "catalogue_total": total });
        if let Some(error) = &error {
            payload["catalogue_error"] = json!(error);
        }
        Ok(obj! { "text" => payload.to_string(), "installed" => rows, "catalogue_total" => total })
    }

    /// The running apps with their windows, then what the installed
    /// catalogue holds for the query (listComputerApps,
    /// input/targeting.ts:151-170).
    pub(super) fn list_apps(&self, req: &Req) -> Res<Obj> {
        let windows = self.desktop.windows().map_err(|_| "could not enumerate apps".to_string())?;
        let query = req.text("query");
        let (installed, total, _) = self.installed_rows(&query);
        let payload = apps_payload(running_apps(&windows), &query, &installed, total);
        Ok(obj! { "text" => payload.to_string() })
    }

    /// Whether a saved-login owner's process has ended, as the OS proves it;
    /// never touches the desktop (Do-ProcessFate, runtime-saved-login.ps1:330-347).
    pub(super) fn process_fate(&self, req: &Req) -> Res<Obj> {
        match self.desktop.process_fate(&req.text("pid"), &req.text("created")) {
            Value::Object(fate) => Ok(fate),
            other => Err(format!("process_fate: the desktop answered {other}")),
        }
    }
}

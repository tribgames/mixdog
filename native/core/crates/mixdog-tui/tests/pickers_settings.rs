//! The settings pickers (Settings, Update, Auto-clear, Profile, Developer) against a recording fake host: what each row shows,
//! which writes the arrows and Enter perform, where Enter navigates and Esc returns (the ports of `settings-picker.test.mjs`
//! and `maintenance-pickers.test.mjs`).

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use mixdog_term::paste::{PastedImage, PromptContent};
use mixdog_tui::app::AppCtx;
use mixdog_tui::pickers::PickerKind;
use mixdog_tui::pickers::settings::host::PickerHost;
use mixdog_tui::pickers::settings::panel::Panel;
use mixdog_tui::pickers::settings::{self, PickerController, SettingsState};
use mixdog_tui::slash::host::{Opener, PromptSurface, SlashHost, SlashState, SubmitOptions, TextPrompt, Tone};
use mixdog_tui::surface::owner::PanelSurface;
use mixdog_tui::surface::{SurfaceClaim, SurfaceKind};
use mixdog_tui_widgets::picker::PickerItem;
use mixdog_tui_widgets::picker::layout::FooterInput;
use serde_json::{Map, Value, json};

type Handler = Box<dyn FnMut(&Value) -> Result<Value, String>>;
type Hook = Box<dyn FnMut(&mut Fake, &str)>;

/// Which pickers the code under test owns: the others are logged where they open, as the Node factory's injected openers were.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Settings is real; Auto-clear, Profile, Update and Developer are logged.
    Settings,
    /// Those four are real; the return to Settings is logged.
    Maintenance,
}

struct Fake {
    kind: Kind,
    handlers: HashMap<String, Handler>,
    hook: Option<Hook>,
    /// The events of the scenario in the shape `record-pickers-settings.mjs` logs them.
    log: Vec<Value>,
    surface: PanelSurface<Panel, (), ()>,
    controller: Option<Box<dyn PickerController>>,
    settings: SettingsState,
    prompt: Option<TextPrompt>,
    workflow: Value,
}

impl Fake {
    fn new(kind: Kind) -> Self {
        Self {
            kind,
            handlers: HashMap::new(),
            hook: None,
            log: Vec::new(),
            surface: PanelSurface::new(),
            controller: None,
            settings: SettingsState::default(),
            prompt: None,
            workflow: json!({"id": "default"}),
        }
    }

    /// Scripts the store's answer to `action`.
    fn on(&mut self, action: &str, handler: impl FnMut(&Value) -> Result<Value, String> + 'static) {
        self.handlers.insert(action.to_owned(), Box::new(handler));
    }

    /// Scripts `action` to answer `value` every time.
    fn answer(&mut self, action: &str, value: Value) {
        self.on(action, move |_| Ok(value.clone()));
    }

    fn fail(&mut self, action: &str, text: &str) {
        let text = text.to_owned();
        self.on(action, move |_| Err(text.clone()));
    }

    fn open_picker_by(&mut self, opener: Opener, options: Value) {
        self.open(opener, options).expect("the fake opener never fails");
    }

    fn press(&mut self, key: impl FnOnce(&mut dyn PickerController, &mut Fake)) {
        let mut controller = self.controller.take().expect("a picker is open");
        key(controller.as_mut(), self);
        if self.controller.is_none() {
            self.controller = Some(controller);
        }
    }

    fn left(&mut self, value: &str) {
        self.press(|picker, host| picker.left(host, value));
    }

    fn right(&mut self, value: &str) {
        self.press(|picker, host| picker.right(host, value));
    }

    fn select(&mut self, value: &str) {
        self.press(|picker, host| picker.select(host, value));
    }

    fn confirm(&mut self, value: &str) {
        self.press(|picker, host| picker.confirm(host, value));
    }

    fn cancel(&mut self) {
        self.press(|picker, host| picker.cancel(host));
    }

    fn panel(&self) -> Option<&Panel> {
        self.surface.picker()
    }

    fn title(&self) -> Option<&str> {
        self.panel().map(|panel| panel.title.as_str())
    }

    fn row(&self, value: &str) -> PickerItem {
        let panel = self.panel().expect("a panel is on screen");
        panel.items.iter().find(|item| item.value == value).unwrap_or_else(|| panic!("no row {value}")).clone()
    }

    fn values(&self) -> Vec<String> {
        self.panel().expect("a panel is on screen").items.iter().map(|item| item.value.clone()).collect()
    }

    fn notices(&self) -> Vec<(String, String)> {
        self.log
            .iter()
            .filter(|event| event[0] == "notice")
            .map(|event| (event[1].as_str().unwrap_or_default().to_owned(), event[2].as_str().unwrap_or_default().to_owned()))
            .collect()
    }

    fn messages(&self) -> Vec<String> {
        self.notices().into_iter().map(|(message, _)| message).collect()
    }

    fn last_notice(&self) -> (String, String) {
        self.notices().pop().expect("a notice was pushed")
    }

    fn calls(&self, action: &str) -> Vec<Value> {
        self.log.iter().filter(|event| event[0] == "call" && event[1] == action).map(|event| event[2].clone()).collect()
    }

    fn opened(&self) -> Vec<(String, Value)> {
        self.log.iter().filter(|event| event[0] == "open").map(|event| (event[1].as_str().unwrap_or_default().to_owned(), event[2].clone())).collect()
    }

    fn cleared(&self) -> Vec<String> {
        self.log.iter().filter(|event| event[0] == "clearModelCaches").map(|event| event[1].as_str().unwrap_or_default().to_owned()).collect()
    }
}

/// The prompt as `record-pickers-settings.mjs` logs it: the Node prompt's function members are `true` (an absent
/// `returnTo` of an Auto-clear prompt is `null`).
fn prompt_json(prompt: &TextPrompt) -> Value {
    let mut map = Map::new();
    map.insert("kind".into(), json!(prompt.kind));
    map.insert("label".into(), json!(prompt.label));
    map.insert("hint".into(), json!(prompt.hint));
    if let Some(initial) = &prompt.initial_value {
        map.insert("initialValue".into(), json!(initial));
    }
    for (key, value) in &prompt.fields {
        if key == "_returnTo" {
            map.insert("returnTo".into(), json!(true));
        } else {
            map.insert(key.clone(), value.clone());
        }
    }
    if prompt.kind == "autoclear-provider" && !map.contains_key("returnTo") {
        map.insert("returnTo".into(), Value::Null);
    }
    Value::Object(map)
}

impl AppCtx for Fake {
    fn store_call(&mut self, action: &str, args: Value) -> Result<Value, String> {
        if !self.handlers.contains_key(action) {
            // The store has no such method: `store.method?.()` answered `undefined`.
            return Ok(Value::Null);
        }
        self.log.push(json!(["call", action, args]));
        if let Some(mut hook) = self.hook.take() {
            hook(self, action);
            if self.hook.is_none() {
                self.hook = Some(hook);
            }
        }
        let handler = self.handlers.get_mut(action).expect("checked above");
        handler(&args)
    }

    fn claim_surface(&mut self, kind: SurfaceKind) -> SurfaceClaim {
        SurfaceClaim { kind, epoch: self.surface.epoch().current() }
    }

    fn open_picker(&mut self, _kind: PickerKind) -> SurfaceClaim {
        self.claim_surface(SurfaceKind::Picker)
    }
}

impl PickerHost for Fake {
    fn claim_picker(&mut self) -> SurfaceClaim {
        self.claim_surface(SurfaceKind::Picker)
    }

    fn paint_panel(&mut self, claim: SurfaceClaim, panel: &Panel) -> Option<SurfaceClaim> {
        if !self.owns_surface(claim) {
            return None;
        }
        self.surface.set_picker(Some(panel.clone()));
        Some(self.surface_claim())
    }

    fn clear_context(&mut self, claim: SurfaceClaim) -> Option<SurfaceClaim> {
        if !self.owns_surface(claim) {
            return None;
        }
        // Clearing the context panel hands the surface back, as closing a picker does.
        self.surface.supersede();
        Some(self.surface_claim())
    }

    fn settings_state(&mut self) -> &mut SettingsState {
        &mut self.settings
    }

    fn route_model_label(&self, route: &Value) -> String {
        match route.get("model") {
            Some(model) if !model.is_null() => {
                format!("{}@{}", model.as_str().unwrap_or_default(), route.get("provider").and_then(Value::as_str).unwrap_or_default())
            }
            _ => "(unset)".to_owned(),
        }
    }
}

impl Fake {
    fn surface_claim(&self) -> SurfaceClaim {
        SurfaceClaim { kind: SurfaceKind::Picker, epoch: self.surface.epoch().current() }
    }
}

fn snapshot() -> Value {
    json!({
        "autoClear": {"enabled": true, "idleMs": 3_600_000, "provider": "openai"},
        "compaction": {"auto": true},
        "toolModules": {"webSearch": {"enabled": true}, "memory": {"enabled": false}},
        "systemShell": {"source": "config", "command": "pwsh", "effective": "pwsh -NoLogo"},
        "outputStyle": {"current": {"id": "simple", "label": "Simple"}},
        "webSearchRoute": {"provider": "openai", "model": "gpt-web"},
        "profile": {"title": "Jay", "languageEntry": {"label": "Korean"}, "experienceLevelEntry": {"label": "Vibe coder"}},
        "mcp": {"connectedCount": 1, "configuredCount": 2, "failedCount": 1},
        "plugins": {"count": 3},
        "skills": {"count": 12},
        "updateSettings": {"currentVersion": "1.0.0", "latestVersion": "1.1.0", "updateAvailable": true},
    })
}

fn themes() -> Value {
    json!([{"id": "dawn", "label": "Dawn"}, {"id": "dusk", "label": "Dusk"}])
}

/// A Settings host whose store answers the snapshot and the themes.
fn settings_host() -> Fake {
    let mut host = Fake::new(Kind::Settings);
    host.answer("getSettingsSnapshot", snapshot());
    host.answer("getTheme", json!("dusk"));
    host.answer("listThemes", themes());
    host
}

fn open_settings(host: &mut Fake) {
    host.open_picker_by(Opener::Settings, json!({}));
}

// ------------------------------------------------------------- Settings

#[test]
fn arrows_toggle_write_through_the_store_and_refresh_the_panel() {
    let mut host = settings_host();
    host.answer("setAutoClear", json!({"enabled": false}));
    host.answer("setCompactionSettings", json!({"auto": false}));
    host.answer("setWebSearchEnabled", json!(true));
    host.answer("setMemoryToolsEnabled", json!(true));
    open_settings(&mut host);
    host.left("autoclear");
    host.right("autocompact");
    host.select("web-search-enabled");
    host.left("memory-enabled");
    assert_eq!(host.calls("setAutoClear"), vec![json!([{"enabled": false}])]);
    assert_eq!(host.calls("setCompactionSettings"), vec![json!([{"auto": false}])]);
    assert_eq!(host.calls("setWebSearchEnabled"), vec![json!([false])]);
    assert_eq!(host.calls("setMemoryToolsEnabled"), vec![json!([true])]);
    assert_eq!(host.messages(), ["Auto-clear off", "Compaction auto off", "Web search off \u{b7} new sessions", "Memory on \u{b7} new sessions"]);
    assert_eq!(host.title(), Some("Settings"), "the post-write refresh repainted Settings");
}

#[test]
fn writes_that_answer_nothing_or_fail_are_notices() {
    let mut host = settings_host();
    host.answer("setAutoClear", Value::Null);
    host.answer("setCompactionSettings", json!(false));
    host.fail("setWebSearchEnabled", "denied");
    open_settings(&mut host);
    host.left("autoclear");
    host.right("autocompact");
    host.select("web-search-enabled");
    host.left("memory-enabled");
    assert_eq!(
        host.notices(),
        [
            ("autoclear unavailable".to_owned(), "warn".to_owned()),
            ("compaction setting is busy".to_owned(), "warn".to_owned()),
            ("Web search setting failed: denied".to_owned(), "error".to_owned()),
            ("Memory setting is busy".to_owned(), "warn".to_owned()),
        ]
    );
}

// -------------------------------------------------------------- Update

fn update_host() -> Fake {
    let mut host = Fake::new(Kind::Maintenance);
    host.answer("getUpdateSettings", json!({"currentVersion": "1.0.0", "latestVersion": "1.1.0", "updateAvailable": true}));
    host.answer("getUpdateStatus", json!({"phase": "idle"}));
    host.answer("checkForUpdate", Value::Null);
    host
}

#[test]
fn update_now_reports_the_installed_version_and_the_panel_shows_restart_to_apply() {
    let phase = Rc::new(RefCell::new("idle".to_owned()));
    let mut host = update_host();
    let status = Rc::clone(&phase);
    host.on("getUpdateStatus", move |_| {
        Ok(if *status.borrow() == "installed" { json!({"phase": "installed", "version": "1.1.0"}) } else { json!({"phase": "idle"}) })
    });
    let status = Rc::clone(&phase);
    host.on("runUpdateNow", move |_| {
        *status.borrow_mut() = "installed".to_owned();
        Ok(json!({"ok": true, "version": "1.1.0"}))
    });
    host.open_picker_by(Opener::Update, json!({"returnTo": "settings"}));
    host.confirm("update-now");
    assert_eq!(host.last_notice(), ("v1.1.0 installed \u{2014} restart to apply".to_owned(), "warn".to_owned()));
    assert_eq!(host.row("current").meta, "1.0.0 \u{2192} 1.1.0");
    assert_eq!(host.panel().expect("a panel").confirm_buttons[0].label, "v1.1.0 installed \u{2014} restart to apply");
    // Nothing runs a second time once installed.
    host.confirm("update-now");
    assert_eq!(host.calls("runUpdateNow").len(), 1);
    host.cancel();
    assert_eq!(host.log.iter().filter(|event| event[0] == "returnTo").count(), 1);
    assert_eq!(host.title(), None);
}

#[test]
fn update_failures_are_notices_and_an_install_in_progress_cannot_be_started_again() {
    let mut host = update_host();
    host.fail("getUpdateSettings", "offline");
    host.answer("getUpdateStatus", json!({"phase": "installing"}));
    host.fail("checkForUpdate", "no network");
    host.fail("setAutoUpdate", "denied");
    host.answer("runUpdateNow", json!({"ok": false, "error": "disk full"}));
    host.open_picker_by(Opener::Update, json!({}));
    assert_eq!(host.row("latest").meta, "unknown");
    assert_eq!(host.panel().expect("a panel").confirm_buttons[0].label, "Installing\u{2026}");
    host.select("auto-update");
    host.select("latest");
    host.confirm("update-now");
    assert_eq!(host.messages(), ["auto-update failed: denied", "update check failed: no network"], "an installing run is not started again");

    let mut host = update_host();
    host.answer("runUpdateNow", json!({"ok": false}));
    host.open_picker_by(Opener::Update, json!({}));
    host.confirm("update-now");
    assert_eq!(host.notices(), [("Updating\u{2026}".to_owned(), "info".to_owned()), ("Update failed: unknown error".to_owned(), "error".to_owned())]);
    host.fail("runUpdateNow", "boom");
    host.confirm("update-now");
    assert_eq!(host.last_notice(), ("Update failed: boom".to_owned(), "error".to_owned()));
}

// ----------------------------------------------------------- Auto-clear

// -------------------------------------------------------------- Profile

// ------------------------------------------------------------ Developer

const OAUTH_RISK_WARNING: &str = "Using this provider through OAuth carries a high risk of penalties such as account restrictions.";

fn developer_values() -> Rc<RefCell<BTreeMap<String, bool>>> {
    Rc::new(RefCell::new(
        [("antigravityOAuth", false), ("cursorOAuth", false), ("traceWire", false), ("verbose", true)]
            .into_iter()
            .map(|(id, on)| (id.to_owned(), on))
            .collect(),
    ))
}

fn developer_view(values: &BTreeMap<String, bool>) -> Value {
    let option = |id: &str, label: &str, extra: Value| {
        let mut option = json!({"id": id, "label": label, "description": format!("{label} description."), "enabled": values[id]});
        for (key, value) in extra.as_object().into_iter().flatten() {
            option[key] = value.clone();
        }
        option
    };
    json!({"sections": [
        {"id": "providers", "label": "Providers", "options": [
            option("antigravityOAuth", "Gemini (Antigravity)", json!({"warning": OAUTH_RISK_WARNING, "provider": "antigravity-oauth"})),
            option("cursorOAuth", "Cursor", json!({"warning": OAUTH_RISK_WARNING, "provider": "cursor-oauth"})),
        ]},
        {"id": "diagnostics", "label": "Diagnostics", "options": [
            option("traceWire", "Trace wire", json!({})),
            option("verbose", "Verbose", json!({})),
        ]},
    ]})
}

fn developer_host() -> (Fake, Rc<RefCell<Vec<(String, bool)>>>) {
    let values = developer_values();
    let writes = Rc::new(RefCell::new(Vec::new()));
    let mut host = Fake::new(Kind::Maintenance);
    let read = Rc::clone(&values);
    host.on("getDeveloperSettings", move |_| Ok(developer_view(&read.borrow())));
    let (written, log) = (Rc::clone(&values), Rc::clone(&writes));
    host.on("setDeveloperOption", move |args| {
        let (id, enabled) = (args[0].as_str().expect("an id").to_owned(), args[1] == json!(true));
        log.borrow_mut().push((id.clone(), enabled));
        written.borrow_mut().insert(id, enabled);
        Ok(developer_view(&written.borrow()))
    });
    (host, writes)
}

#[test]
fn developer_option_with_a_warning_turns_on_only_after_its_confirmation_off_needs_none() {
    let (mut host, writes) = developer_host();
    host.open_picker_by(Opener::Developer, json!({}));
    host.select("providers");
    let rows: Vec<(String, String)> = host.panel().expect("a panel").items.iter().map(|item| (item.label.clone(), item.meta.clone())).collect();
    assert_eq!(rows, [("Gemini (Antigravity)", "Off"), ("Cursor", "Off")].map(|(label, meta)| (label.to_owned(), meta.to_owned())));

    host.right("cursorOAuth");
    assert_eq!(host.title(), Some("Turn on Cursor"));
    assert_eq!(host.values(), ["cancel", "accept"]);
    let lines: Vec<String> = host
        .panel()
        .expect("a panel")
        .footer
        .iter()
        .map(|line| match line {
            FooterInput::Object { text, .. } => text.clone(),
            FooterInput::Plain(text) => text.clone(),
        })
        .collect();
    assert!(lines.len() > 1 && lines.iter().all(|line| line.len() <= 60), "the warning is wrapped, not truncated: {lines:?}");
    assert_eq!(lines.join(" "), OAUTH_RISK_WARNING);
    assert!(writes.borrow().is_empty(), "the warning asks before writing");

    host.select("cancel");
    assert_eq!(host.title(), Some("Developer \u{b7} Providers"));
    host.select("cursorOAuth");
    host.cancel();
    assert_eq!(host.title(), Some("Developer \u{b7} Providers"));
    assert_eq!(host.row("cursorOAuth").meta, "Off");
    assert!(writes.borrow().is_empty(), "Cancel and Esc write nothing");
    assert!(host.cleared().is_empty());

    host.right("cursorOAuth");
    host.select("accept");
    assert_eq!(*writes.borrow(), [("cursorOAuth".to_owned(), true)]);
    assert_eq!(host.last_notice(), ("Cursor on".to_owned(), "info".to_owned()));
    assert_eq!(host.title(), Some("Developer \u{b7} Providers"));
    assert_eq!(host.row("cursorOAuth").meta, "On");
    assert_eq!(host.row("antigravityOAuth").meta, "Off", "each provider has its own toggle");
    assert_eq!(host.cleared(), ["all"], "turning a provider on drops the cached model list");

    host.left("cursorOAuth");
    assert_eq!(writes.borrow().last(), Some(&("cursorOAuth".to_owned(), false)));
    assert_eq!(host.row("cursorOAuth").meta, "Off");
    assert_eq!(host.cleared(), ["all", "all"], "turning it off drops the cached model list too");
}

impl SlashHost for Fake {
    fn state(&self) -> SlashState {
        SlashState { provider: "openai".into(), model: "gpt-5".into(), workflow: self.workflow.clone(), ..SlashState::default() }
    }

    fn push_notice(&mut self, text: &str, tone: Tone) {
        self.log.push(json!(["notice", text, tone.as_str()]));
    }

    fn push_notice_ttl(&mut self, text: &str, tone: Tone, _ttl_ms: u64) {
        self.push_notice(text, tone);
    }

    fn now_ms(&self) -> u64 {
        0
    }

    fn has_store_method(&self, name: &str) -> bool {
        self.handlers.contains_key(name)
    }

    fn clear_context_panel(&mut self) {}

    fn close_usage_panel(&mut self) {}

    fn paint_loading_frame(&mut self, _command: &str, _title: &str) -> Option<SurfaceClaim> {
        None
    }

    fn owns_surface(&self, claim: SurfaceClaim) -> bool {
        self.surface.epoch().is_current(claim.epoch)
    }

    fn close_surface(&mut self, claim: SurfaceClaim) {
        if self.owns_surface(claim) {
            self.surface.set_picker(None);
        }
    }

    fn paint_stop_confirm(&mut self, _claim: SurfaceClaim, _title: &str, _commands: &[String]) {}

    fn open(&mut self, opener: Opener, options: Value) -> Result<(), String> {
        let owned = match self.kind {
            Kind::Settings => opener == Opener::Settings,
            Kind::Maintenance => {
                matches!(opener, Opener::AutoClear | Opener::Profile | Opener::Update | Opener::Developer)
            }
        };
        if owned {
            if let Opening::Open(controller) = settings::open(self, opener, &options) {
                self.controller = Some(controller);
            }
        } else if opener == Opener::Settings {
            self.log.push(json!(["returnTo"]));
        } else {
            let name = if opener.as_str() == "outputstyle" { "output-style" } else { opener.as_str() };
            self.log.push(json!(["open", name, options]));
        }
        Ok(())
    }

    fn open_with_return(&mut self, opener: Opener, options: Value, _target: &TextPrompt) -> Result<(), String> {
        self.open(opener, options)
    }

    fn register_project(&mut self, _path: &str) -> Result<(), String> {
        Ok(())
    }

    fn enter_project(&mut self, _target: &str) {}

    fn login_mcp_server(&mut self, _name: &str) {}

    fn logout_mcp_server(&mut self, _name: &str) {}

    fn btw_ask(&mut self, _question: &str) {}

    fn run_doctor(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn request_exit(&mut self) {}

    fn force_render_repaint(&mut self) {}

    fn supersede_panel_epoch(&mut self) -> u64 {
        self.surface.supersede()
    }

    fn is_panel_epoch_current(&self, token: u64) -> bool {
        self.surface.epoch().is_current(token)
    }

    fn write_token(&self, _surface: PromptSurface) -> u64 {
        0
    }

    fn set_write_token(&mut self, _surface: PromptSurface, _token: u64) {}

    fn provider_prompt(&self) -> Option<TextPrompt> {
        None
    }

    fn settings_prompt(&self) -> Option<TextPrompt> {
        self.prompt.clone()
    }

    fn set_prompt(&mut self, surface: PromptSurface, next: Option<TextPrompt>) {
        if surface != PromptSurface::Settings {
            return;
        }
        if let Some(prompt) = &next {
            self.log.push(json!(["prompt", prompt_json(prompt)]));
        }
        self.prompt = next;
    }

    fn mark_prompt_submitting(&mut self, _surface: PromptSurface, _target: &TextPrompt) {}

    fn oauth_submitting(&self) -> bool {
        false
    }

    fn set_oauth_submitting(&mut self, _value: bool) {}

    fn oauth_complete_code(&mut self, _target: &TextPrompt, _code: &str) -> Result<(), String> {
        Ok(())
    }

    fn oauth_success_return(&mut self, _target: &TextPrompt) -> bool {
        false
    }

    fn oauth_failure_return(&mut self, _target: &TextPrompt, _error: &str) {}

    fn provider_after_save(&mut self, _target: &TextPrompt) -> bool {
        false
    }

    fn clear_model_caches(&mut self, scope: &str) {
        self.log.push(json!(["clearModelCaches", scope]));
    }

    fn pasted_images(&self) -> BTreeMap<u64, PastedImage> {
        BTreeMap::new()
    }

    fn pasted_texts(&self) -> BTreeMap<u64, String> {
        BTreeMap::new()
    }

    fn clear_pasted_images(&mut self, _ids: Option<&BTreeSet<u64>>) {}

    fn clear_pasted_texts(&mut self, _ids: Option<&BTreeSet<u64>>) {}

    fn arm_transcript_follow(&mut self) {}

    fn store_submit(&mut self, _method: &str, _content: &PromptContent, _options: Option<&SubmitOptions>) -> Result<Value, String> {
        Ok(Value::Null)
    }
}

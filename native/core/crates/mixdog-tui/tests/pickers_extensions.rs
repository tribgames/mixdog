//! The Rust extension pickers: the item lists, the notices, the store call logs, the prompts and the
//! panels left on screen of whole scenarios driven by a scripted store, plus the toggle settling after Esc, the status
//! normalisation, the formatters and the selector's caps.

use std::collections::BTreeMap;

use mixdog_term::os::{FolderPick, FolderPickOptions};
use mixdog_tui::app::AppCtx;
use mixdog_tui::pickers::PickerKind;
use mixdog_tui::pickers::extensions::disabled_skills::SkillSet;
use mixdog_tui::pickers::extensions::message_selector::{has_user_messages, selectable_user_items};
use mixdog_tui::pickers::extensions::{Action, ExtPanel, Extensions, ExtensionsHost};
use mixdog_tui::slash::host::{Opener, PromptSurface, TextPrompt, Tone};
use mixdog_tui::surface::epoch::PanelValue;
use mixdog_tui::surface::owner::PanelSurface;
use mixdog_tui::surface::{SurfaceClaim, SurfaceKind};
use mixdog_tui_widgets::picker::IndexMode;
use serde_json::{Value, json};
const NOW_MS: u64 = 1_000_000;

/// What the recorder logs apart.
const CHANNELS: [&str; 9] = ["calls", "notices", "paints", "prompts", "returns", "clipboard", "hints", "errors", "values"];

fn action_name(action: &Action) -> Value {
    let name = match action {
        Action::Noop | Action::Line(_) | Action::Project(_) => return Value::Null,
        Action::Server { .. } => "server",
        Action::Skill { .. } => "skill",
        Action::View(_) => "view",
        Action::Plugin(_) => "plugin",
        Action::Installed => "installed",
        Action::Add => "add",
        Action::Info => "info",
        Action::Update => "update",
        Action::EnableMcp => "enable-mcp",
        Action::CopyRoot => "copy-root",
        Action::CopyMcpName => "copy-mcp-name",
        Action::Uninstall => "uninstall",
        Action::AddCore => "add-core",
        Action::CoreList(_) => "core-list",
        Action::CoreEntry(_) => "core-entry",
        Action::Delete => "delete",
        Action::Edit => "edit",
        Action::Current => "current",
        Action::Use => "use",
        Action::Enable => "enable",
        Action::Disable => "disable",
    };
    json!(name)
}

fn snap_panel(panel: &ExtPanel) -> Value {
    let items: Vec<Value> = panel
        .items
        .iter()
        .map(|item| {
            json!({
                "value": item.value,
                "label": item.label,
                "marker": item.marker,
                "markerColor": item.marker_tone.map(|tone| format!("{tone:?}").to_lowercase()),
                "meta": item.meta,
                "description": item.description,
                "action": action_name(&item.action),
            })
        })
        .collect();
    let footer = panel.entry_footer.then(|| {
        panel
            .items
            .iter()
            .map(|item| match &item.action {
                Action::CoreEntry(entry) => entry.sentence().to_owned(),
                _ => String::new(),
            })
            .collect::<Vec<_>>()
    });
    json!({
        "kind": (!panel.kind.is_empty()).then_some(&panel.kind),
        "title": panel.title,
        "description": panel.description,
        "loading": panel.loading,
        "help": panel.help,
        "labelWidth": panel.label_width,
        "metaWidth": panel.meta_width,
        "indexMode": panel.index_mode.map(|mode| match mode {
            IndexMode::Always => "always",
            IndexMode::Never => "never",
            IndexMode::Auto => "auto",
        }),
        "initialIndex": panel.initial_index,
        "adjust": panel.adjustable(),
        "footer": footer,
        "items": items,
    })
}

fn snap_prompt(prompt: &Option<TextPrompt>) -> Value {
    let Some(prompt) = prompt else { return Value::Null };
    let field = |key: &str| prompt.fields.get(key).cloned().unwrap_or(Value::Null);
    json!({
        "kind": prompt.kind,
        "label": prompt.label,
        "hint": prompt.hint,
        "initialValue": prompt.initial_value,
        "providerName": field("providerName"),
        "detail": field("detail"),
        "projectPath": field("projectPath"),
        "skillName": field("skillName"),
        "_id": field("_id"),
        "_indexRevision": field("_indexRevision"),
        "_projectId": field("_projectId"),
        "_singleSentence": field("_singleSentence"),
    })
}

/// A recording host over a scripted store, with the surface of the application.
struct Fake {
    store: BTreeMap<String, Value>,
    sequence: BTreeMap<String, usize>,
    surface: PanelSurface<ExtPanel, (), ()>,
    log: BTreeMap<&'static str, Vec<Value>>,
    provider: Option<TextPrompt>,
    settings: Option<TextPrompt>,
    disabled: SkillSet,
    items: Vec<Value>,
    cwd: String,
    pick: Value,
    copy_fails: Option<String>,
    /// A store call of this method supersedes the surface first (Esc lands while it is in flight).
    esc_on: Option<&'static str>,
    now: u64,
}

impl Fake {
    fn new(spec: &Value) -> Self {
        let store = spec.get("store").and_then(Value::as_object).map(|map| map.clone().into_iter().collect()).unwrap_or_default();
        Self {
            store,
            sequence: BTreeMap::new(),
            surface: PanelSurface::new(),
            log: CHANNELS.iter().map(|name| (*name, Vec::new())).collect(),
            provider: None,
            settings: None,
            disabled: spec
                .get("disabled")
                .and_then(Value::as_array)
                .map(|names| names.iter().filter_map(|name| name.as_str().map(str::to_owned)).collect())
                .unwrap_or_default(),
            items: spec.get("items").and_then(Value::as_array).cloned().unwrap_or_default(),
            cwd: spec.get("cwd").and_then(Value::as_str).unwrap_or("C:\\current").to_owned(),
            pick: spec.get("pickFolder").cloned().unwrap_or_else(|| json!({"available": true, "path": null})),
            copy_fails: spec.get("copyFails").and_then(Value::as_str).map(str::to_owned),
            esc_on: None,
            now: NOW_MS,
        }
    }

    fn push(&mut self, channel: &'static str, entry: Value) {
        self.log.get_mut(channel).expect("a known channel").push(entry);
    }

    fn live(&self) -> Option<ExtPanel> {
        self.surface.live_picker().cloned()
    }
}

impl AppCtx for Fake {
    fn store_call(&mut self, action: &str, args: Value) -> Result<Value, String> {
        let args = args.as_array().cloned().unwrap_or_default();
        if self.esc_on == Some(action) {
            self.surface.supersede();
        }
        let Some(script) = self.store.get(action).cloned() else {
            // The hook that holds the disabled set always writes through; a method the store lacks answers nothing.
            if action == "setDisabledSkills" {
                self.push("calls", json!([action, args[0]]));
            }
            return Ok(Value::Null);
        };
        let mut entry = vec![json!(action)];
        entry.extend(args.iter().cloned());
        self.push("calls", Value::Array(entry));
        let answer = match script.get("$seq").and_then(Value::as_array) {
            Some(answers) => {
                let at = self.sequence.entry(action.to_owned()).or_insert(0);
                let answer = answers[(*at).min(answers.len() - 1)].clone();
                *at += 1;
                answer
            }
            None => script,
        };
        if let Some(text) = answer.get("$throw").and_then(Value::as_str) {
            return Err(text.to_owned());
        }
        if let Some(at) = answer.get("$echo").and_then(Value::as_u64) {
            return Ok(args.get(at as usize).cloned().unwrap_or(Value::Null));
        }
        Ok(answer)
    }

    fn claim_surface(&mut self, kind: SurfaceKind) -> SurfaceClaim {
        self.surface.surface_claim(kind)
    }

    fn open_picker(&mut self, _kind: PickerKind) -> SurfaceClaim {
        self.surface.surface_claim(SurfaceKind::Picker)
    }
}

impl ExtensionsHost for Fake {
    fn has_store_method(&self, name: &str) -> bool {
        self.store.contains_key(name)
    }

    fn push_notice(&mut self, text: &str, tone: Tone) {
        self.push("notices", json!([text, tone.as_str()]));
    }

    fn push_plain_notice(&mut self, text: &str) {
        self.push("notices", json!([text, "plain"]));
    }

    fn now_ms(&self) -> u64 {
        self.now
    }

    fn owns(&self, claim: SurfaceClaim) -> bool {
        self.surface.epoch().is_current(claim.epoch)
    }

    fn paint(&mut self, claim: &mut SurfaceClaim, panel: Option<ExtPanel>) -> bool {
        if !self.owns(*claim) {
            return false;
        }
        self.push("paints", panel.as_ref().map_or(Value::Null, snap_panel));
        self.surface.set_picker(panel);
        claim.epoch = self.surface.epoch().current();
        true
    }

    fn close_claim(&mut self, claim: &mut SurfaceClaim) -> bool {
        if !self.owns(*claim) {
            return false;
        }
        self.push("paints", Value::Null);
        self.surface.set_picker(None);
        // Closing hands the surface back for good.
        claim.epoch = u64::MAX;
        true
    }

    fn clear_context(&mut self, claim: &mut SurfaceClaim) -> bool {
        if !self.owns(*claim) {
            return false;
        }
        self.surface.supersede();
        claim.epoch = self.surface.epoch().current();
        true
    }

    fn close_usage_panel(&mut self) {}

    fn is_panel_epoch_current(&self, token: u64) -> bool {
        self.surface.epoch().is_current(token)
    }

    fn picker_kind(&self) -> Option<String> {
        self.surface.live_picker().map(|panel| panel.kind().to_owned()).filter(|kind| !kind.is_empty())
    }

    fn project_request(&self) -> Option<u64> {
        self.surface.live_picker().and_then(|panel| panel.request_id)
    }

    fn set_prompt(&mut self, surface: PromptSurface, next: Option<TextPrompt>) {
        let (name, slot) = match surface {
            PromptSurface::Provider => ("provider", &mut self.provider),
            PromptSurface::Settings => ("settings", &mut self.settings),
        };
        *slot = next;
        let entry = json!([name, snap_prompt(slot)]);
        self.push("prompts", entry);
    }

    fn provider_prompt(&self) -> Option<TextPrompt> {
        self.provider.clone()
    }

    fn open(&mut self, opener: Opener, _options: Value) -> Result<(), String> {
        self.push("returns", json!(opener.as_str()));
        Ok(())
    }

    fn copy_to_clipboard(&mut self, text: &str) -> Result<(), String> {
        if let Some(error) = &self.copy_fails {
            return Err(error.clone());
        }
        self.push("clipboard", json!(text));
        Ok(())
    }

    fn pick_folder(&mut self, options: &FolderPickOptions) -> FolderPick {
        self.push("calls", json!(["pickFolder", {"title": options.title, "initialPath": options.initial_path}]));
        let answer = self.pick.clone();
        if answer.get("$throw").is_some() {
            // A dialog that fails is a dialog that is not there.
            return FolderPick { available: false, path: None, reason: None };
        }
        FolderPick {
            available: answer.get("available") != Some(&Value::Bool(false)),
            path: answer.get("path").and_then(Value::as_str).map(str::to_owned),
            reason: answer.get("reason").and_then(Value::as_str).map(str::to_owned),
        }
    }

    fn cwd(&self) -> String {
        self.cwd.clone()
    }

    fn disabled_skills(&self) -> SkillSet {
        self.disabled.clone()
    }

    fn hold_disabled_skills(&mut self, set: SkillSet) {
        self.disabled = set;
    }

    fn transcript_items(&self) -> Vec<Value> {
        self.items.clone()
    }

    fn show_prompt_hint(&mut self, text: &str, tone: Tone) {
        self.push("hints", json!(["hint", text, tone.as_str()]));
    }

    fn clear_prompt_hint(&mut self) {
        self.push("hints", json!(["clear"]));
    }

    fn sync_prompt_layout_rows(&mut self, text: &str) {
        self.push("hints", json!(["sync", text]));
    }

    fn set_prompt_draft_override(&mut self, _id: u64, value: &str) {
        self.push("hints", json!(["draft", value]));
    }

    fn install_pasted_images(&mut self, images: &Value) {
        self.push("hints", json!(["images", images]));
    }

    fn install_pasted_texts(&mut self, texts: &Value) {
        self.push("hints", json!(["texts", texts]));
    }
}

fn fake(store: Value) -> Fake {
    Fake::new(&json!({"store": store}))
}

fn texts(log: &[Value]) -> Vec<String> {
    log.iter().map(|entry| entry[0].as_str().unwrap_or_default().to_owned()).collect()
}

/// The status rows of `demo` from the user and plugin `acme` and the built-in `pdf`, in the states the core gave them.
fn sourced_skills(own: Value, plugin: Value, pdf: Value) -> Value {
    let row = |name: &str, key: &str, source_key: &str, source: &str, description: &str, state: Value| {
        let mut row = json!({"name": name, "key": key, "sourceKey": source_key, "source": source, "description": description});
        row.as_object_mut().unwrap().extend(state.as_object().unwrap().clone());
        row
    };
    json!({"skills": [
        row("demo", "global:demo", "global", "global", "Mine.", own),
        row("demo", "plugin:acme:demo", "plugin:acme", "plugin", "Theirs.", plugin),
        row("pdf", "builtin:pdf", "builtin", "builtin", "Docs.", pdf),
    ]})
}

fn in_use() -> Value {
    json!({"state": "inUse", "hiddenBy": null, "offBy": null})
}

fn hidden_by(source: &str) -> Value {
    json!({"state": "hidden", "hiddenBy": source, "offBy": null})
}

fn off_by(reason: &str) -> Value {
    json!({"state": "off", "hiddenBy": null, "offBy": reason})
}

/// `(value, label, marker, description)` of the Skills rows on screen.
fn skill_rows(host: &Fake) -> Vec<(String, String, String, String)> {
    host.live()
        .expect("the Skills list")
        .items
        .iter()
        .map(|item| (item.value.clone(), item.label.clone(), item.marker.clone(), item.description.clone()))
        .collect()
}

fn skill_row(value: &str, label: &str, marker: &str, description: &str) -> (String, String, String, String) {
    (value.to_owned(), label.to_owned(), marker.to_owned(), description.to_owned())
}

/// A row's switch is one core call naming the row's key; the list then shows what the core reports, never a list the
/// terminal rewrote itself.
#[test]
fn a_shared_name_shows_the_cores_row_states_and_a_switch_asks_the_core_for_that_row_alone() {
    let before = sourced_skills(in_use(), hidden_by("global"), in_use());
    let after = sourced_skills(off_by("source"), in_use(), in_use());
    let mut host = fake(json!({
        "skillsStatus": {"$seq": [before, after]},
        "setSkillEnabled": {"disabled": ["global:demo"]},
    }));
    let mut ext = Extensions::new();
    ext.open(&mut host, Opener::Skills, &json!({}));
    assert_eq!(
        skill_rows(&host),
        [
            skill_row("global:demo", "demo \u{b7} own", "\u{25cf}", "in use \u{b7} global \u{b7} Mine."),
            skill_row("plugin:acme:demo", "demo \u{b7} plugin acme", "\u{25cc}", "hidden by own \u{b7} plugin \u{b7} Theirs."),
            skill_row("pdf", "pdf", "\u{25cf}", "builtin \u{b7} Docs."),
        ]
    );
    let panel = host.live().unwrap();
    ext.select(&mut host, &panel, 0);
    assert_eq!(host.log["calls"].last().map(|call| call[0].clone()), Some(json!("skillsStatus")));
    assert!(host.log["calls"].contains(&json!(["setSkillEnabled", "global:demo", false])));
    assert!(host.log["calls"].iter().all(|call| call[0] != "setDisabledSkills"));
    assert_eq!(host.disabled.names(), ["global:demo"]);
    assert!(host.log["notices"].contains(&json!(["skill disabled: demo (own) (prompt updates next session /clear)", "info"])));
    assert_eq!(
        skill_rows(&host)[..2],
        [
            skill_row("global:demo", "demo \u{b7} own", "\u{25cb}", "off \u{b7} global \u{b7} Mine."),
            skill_row("plugin:acme:demo", "demo \u{b7} plugin acme", "\u{25cf}", "in use \u{b7} plugin \u{b7} Theirs."),
        ]
    );
}

/// A row the core marks `switchable: false` (off for its feature or scope, or a built-in that follows its feature) has no
/// switch: Enter, Left and Right on it send nothing to the core.
#[test]
fn a_row_without_a_switch_sends_nothing() {
    let mut pdf = off_by("scope");
    pdf["switchable"] = json!(false);
    let mut host = fake(json!({"skillsStatus": sourced_skills(in_use(), hidden_by("global"), pdf), "setSkillEnabled": {"disabled": []}}));
    let mut ext = Extensions::new();
    ext.open(&mut host, Opener::Skills, &json!({}));
    let panel = host.live().unwrap();
    assert!(matches!(panel.items[2].action, Action::Noop));
    ext.select(&mut host, &panel, 2);
    assert!(host.log["calls"].iter().all(|call| call[0] != "setSkillEnabled"));
}

/// A project-skills row whose name another source also ships opens a detail panel that names its source; a hidden row cannot
/// be run, since a request runs the name's skill in use.
#[test]
fn the_detail_of_a_shared_name_names_its_source_and_a_hidden_row_is_not_run() {
    let status = sourced_skills(in_use(), hidden_by("global"), in_use());
    let mut host = fake(json!({"skillsStatus": status}));
    let mut ext = Extensions::new();
    ext.open(&mut host, Opener::ProjectSkills, &json!({}));
    let list = host.live().expect("the project skills");
    assert_eq!(list.items[1].value, "plugin:acme:demo");
    ext.select(&mut host, &list, 1);
    let detail = host.live().expect("the detail panel");
    assert_eq!(detail.title, "Skill \u{b7} demo \u{b7} plugin acme");
    assert!(matches!(detail.items[0].action, Action::Noop));
    assert_eq!(detail.items[0].description, "another source's skill of this name is in use");

    ext.open(&mut host, Opener::ProjectSkills, &json!({}));
    let list = host.live().unwrap();
    ext.select(&mut host, &list, 0);
    let detail = host.live().unwrap();
    assert_eq!(detail.title, "Skill \u{b7} demo \u{b7} own");
    ext.select(&mut host, &detail, 0);
    let prompt = host.settings.clone().expect("the request prompt");
    assert_eq!((prompt.label.as_str(), prompt.fields.get("skillName")), ("Skill \u{b7} demo \u{b7} own", Some(&json!("demo"))));

    ext.open(&mut host, Opener::ProjectSkills, &json!({}));
    let list = host.live().unwrap();
    ext.select(&mut host, &list, 2);
    assert_eq!(host.live().unwrap().title, "Skill \u{b7} pdf");
}

/// The project skills list what this session can run: it asks as the session about itself, and a plugin skill the core
/// answers off for its scope is not offered to run, nor switched.
#[test]
fn the_project_skills_ask_for_the_session_and_a_skill_outside_its_scope_is_not_run() {
    let mut plugin = off_by("scope");
    plugin["switchable"] = json!(false);
    let mut host = fake(json!({"skillsStatus": sourced_skills(in_use(), plugin, in_use())}));
    let mut ext = Extensions::new();
    ext.open(&mut host, Opener::ProjectSkills, &json!({}));
    assert_eq!(host.log["calls"].last(), Some(&json!(["skillsStatus", {"scoped": true}])));
    let list = host.live().expect("the project skills");
    ext.select(&mut host, &list, 1);
    let detail = host.live().expect("the detail panel");
    assert!(matches!(detail.items[0].action, Action::Noop));
    assert_eq!(detail.items[0].description, "not in this project");
    assert_eq!(detail.items.len(), 1);
}

#[test]
fn the_login_prompt_is_recognised_and_a_prompt_that_was_replaced_is_left_alone() {
    use mixdog_tui::pickers::extensions::mcp_login::{FLOW_FIELD, is_login_prompt};
    let mut host = fake(json!({
        "beginMcpOAuthLogin": {"flowId": "f1", "state": "pending", "url": "https://auth.example/a"},
        "getMcpOAuthLoginStatus": {"state": "complete"},
    }));
    let mut ext = Extensions::new();
    ext.login.login(&mut host, "srv");
    let prompt = host.provider.clone().expect("the paste prompt");
    assert!(is_login_prompt(&prompt));
    assert_eq!(prompt.fields[FLOW_FIELD], "f1");
    assert_eq!(ext.login.poll_due_at(), Some(NOW_MS + 1500));
    // Before the poll is due nothing is asked.
    ext.login.poll(&mut host);
    assert_eq!(texts(&host.log["calls"]), ["beginMcpOAuthLogin"]);
    // A prompt the user replaced meanwhile stays.
    host.provider = Some(TextPrompt::new("api-key"));
    host.now = NOW_MS + 1500;
    ext.login.poll(&mut host);
    assert_eq!(host.provider.as_ref().map(|prompt| prompt.kind.as_str()), Some("api-key"));
    assert!(host.log["notices"].contains(&json!(["MCP sign-in complete for srv", "info"])));
    assert!(ext.login.poll_due_at().is_none());
}

#[test]
fn the_message_selector_lists_the_newest_twenty_rewindable_prompts_oldest_first() {
    let items: Vec<Value> = (0..25).map(|id| json!({"kind": "user", "id": id, "text": format!("message {id}")})).collect();
    let rows = selectable_user_items(&items, 20);
    assert_eq!(rows.len(), 20);
    assert_eq!(rows[0].id, "5");
    assert_eq!(rows[19].id, "24");

    let mixed = vec![
        json!({"kind": "user", "id": 1, "text": "a"}),
        json!({"kind": "assistant", "id": 2, "text": "b"}),
        json!({"kind": "user", "id": 3, "text": "archived", "archived": true}),
        json!({"kind": "user", "text": "no id"}),
        json!({"kind": "user", "id": 4, "text": "  "}),
        json!({"kind": "user", "id": 5, "text": "  kept  "}),
    ];
    let rows = selectable_user_items(&mixed, 20);
    assert_eq!(rows.iter().map(|row| (row.id.as_str(), row.text.as_str())).collect::<Vec<_>>(), [("1", "a"), ("5", "kept")]);
    assert!(has_user_messages(&mixed));
    assert!(!has_user_messages(&[json!({"kind": "user", "text": " "})]));
}

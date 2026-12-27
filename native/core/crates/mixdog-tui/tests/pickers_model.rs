//! The Rust model, effort, Fast, web search, workflow, output style, agents and theme pickers: scenarios of scripted
//! operations whose store calls, notices, events and on-screen panel are compared step by step, and the ports of the Node unit
//! tests (model-options.test.mjs, model-options-provider-names.test.mjs, model-picker.test.mjs,
//! route-pickers/workflow-picker.test.mjs).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use mixdog_tui::app::AppCtx;
use mixdog_tui::pickers::PickerKind;
use mixdog_tui::pickers::common::{PanelItem, PickerFn, PickerHost, PickerPanel, ProviderSetupRequest, RouteState};
use mixdog_tui::pickers::model::catalog::{CatalogKind, CatalogRefresh, ModelCatalogCaches};
use mixdog_tui::pickers::model::open_model_picker;
use mixdog_tui::pickers::model::options::{self};
use mixdog_tui::pickers::model::picker::{ModelPickerOptions, SelectRoute};
use mixdog_tui::slash::host::Tone;
use mixdog_tui::surface::owner::PanelSurface;
use mixdog_tui::surface::{SurfaceClaim, SurfaceKind};
use mixdog_tui_widgets::picker::PickerItem;
use mixdog_tui_widgets::picker::layout::FooterInput;
use serde_json::{Map, Value, json};

// ---------------------------------------------------------------------------------------------------------------- the host

type Events = Rc<RefCell<Vec<Value>>>;

/// A recording [`PickerHost`] over a real [`PanelSurface`]: the store answers a scenario scripts, the notices and events it
/// logs in the shape `record-pickers-model.mjs` logs them in.
struct Fake {
    surface: PanelSurface<PickerPanel, (), ()>,
    caches: ModelCatalogCaches,
    state: RouteState,
    script: Map<String, Value>,
    calls: Vec<Value>,
    notices: Vec<Value>,
    events: Events,
    clock: u64,
    jobs: VecDeque<CatalogRefresh>,
    setup: Option<ProviderSetupRequest>,
    supersede_next: bool,
}

impl AppCtx for Fake {
    fn store_call(&mut self, action: &str, args: Value) -> Result<Value, String> {
        // The recorded store has the methods a scenario scripts and no others: Node reads the rest with `store?.method?.()`, which
        // makes no call, so an unscripted method is neither logged nor does it supersede the panel.
        if !self.script.contains_key(action) {
            return Ok(Value::Null);
        }
        self.calls.push(json!([action, args]));
        if std::mem::take(&mut self.supersede_next) {
            self.surface.supersede();
        }
        let Some(entry) = self.script.get(action) else { return Ok(Value::Null) };
        let entry = match entry.get("$args") {
            Some(by_args) => {
                let key = serde_json::to_string(&args).expect("args serialize");
                by_args.get(&key).or_else(|| by_args.get("*")).cloned().unwrap_or(Value::Null)
            }
            None => entry.clone(),
        };
        match entry.get("$error") {
            Some(message) => Err(message.as_str().unwrap_or_default().to_owned()),
            None => Ok(entry),
        }
    }

    fn claim_surface(&mut self, kind: SurfaceKind) -> SurfaceClaim {
        self.surface.surface_claim(kind)
    }

    fn open_picker(&mut self, _kind: PickerKind) -> SurfaceClaim {
        self.surface.surface_claim(SurfaceKind::Picker)
    }
}

impl PickerHost for Fake {
    fn push_notice(&mut self, text: &str, tone: Tone) {
        self.notices.push(json!([text, tone.as_str()]));
    }

    fn now_ms(&self) -> u64 {
        self.clock
    }

    fn route_state(&self) -> RouteState {
        self.state.clone()
    }

    fn clear_prompts(&mut self) {
        self.events.borrow_mut().push(json!(["clearProviderPrompt"]));
        self.events.borrow_mut().push(json!(["clearSettingsPrompt"]));
    }

    fn clear_context_panel(&mut self, claim: SurfaceClaim) -> Option<SurfaceClaim> {
        if !self.surface.epoch().is_current(claim.epoch) {
            return None;
        }
        self.events.borrow_mut().push(json!(["context", null]));
        self.surface.supersede();
        Some(self.surface.surface_claim(SurfaceKind::Picker))
    }

    fn close_usage_panel(&mut self) {
        self.events.borrow_mut().push(json!(["closeUsage"]));
    }

    fn owns_surface(&self, claim: SurfaceClaim) -> bool {
        self.surface.epoch().is_current(claim.epoch)
    }

    fn close_surface(&mut self, claim: SurfaceClaim) {
        if self.owns_surface(claim) {
            self.surface.set_picker(None);
            // Closing hands ownership back for good.
            self.surface.supersede();
        }
    }

    fn paint_picker(&mut self, claim: SurfaceClaim, panel: Option<PickerPanel>) -> Option<SurfaceClaim> {
        if !self.owns_surface(claim) {
            return None;
        }
        self.surface.set_picker(panel);
        Some(self.surface.surface_claim(SurfaceKind::Picker))
    }

    fn model_caches(&mut self) -> &mut ModelCatalogCaches {
        &mut self.caches
    }

    fn schedule_catalog_refresh(&mut self, job: CatalogRefresh) {
        self.jobs.push_back(job);
    }

    fn open_provider_setup(&mut self, request: ProviderSetupRequest) {
        self.events.borrow_mut().push(json!(["providerSetup", request.title, request.continue_label, request.continue_description]));
        self.setup = Some(request);
    }
}

const T0: u64 = 1_000_000_000;

fn text(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

impl Fake {
    /// A host for a scenario spec (`{ state, caches, clock, store }`).
    fn new(spec: &Value) -> Self {
        let mut script = Map::new();
        script.insert("listProviderModels".to_owned(), json!([]));
        script.insert("listWebSearchModels".to_owned(), json!([]));
        for (key, value) in spec.get("store").and_then(Value::as_object).into_iter().flatten() {
            script.insert(key.clone(), value.clone());
        }
        let state_spec = spec.get("state").cloned().unwrap_or_else(|| json!({}));
        let state = RouteState {
            provider: state_spec.get("provider").and_then(Value::as_str).unwrap_or("anthropic").to_owned(),
            model: state_spec.get("model").and_then(Value::as_str).unwrap_or("claude-x-1").to_owned(),
            effort: state_spec.get("effort").and_then(Value::as_str).map(str::to_owned),
            fast: state_spec.get("fast").and_then(Value::as_bool).or(Some(false)),
            model_parameters: state_spec.get("modelParameters").cloned().unwrap_or(Value::Null),
            context_percent: state_spec.get("contextPercent").cloned().unwrap_or(Value::Null),
            effort_options: state_spec.get("effortOptions").and_then(Value::as_array).cloned().unwrap_or_default(),
            busy: state_spec.get("busy").and_then(Value::as_bool).unwrap_or(false),
        };
        let mut caches = ModelCatalogCaches::new();
        for (kind, key) in [(CatalogKind::Provider, "provider"), (CatalogKind::WebSearch, "webSearch")] {
            let entry = spec.get("caches").and_then(|caches| caches.get(key));
            let models = entry.and_then(|entry| entry.get("models")).and_then(Value::as_array).cloned();
            caches.store(kind, models, entry.and_then(|entry| entry.get("at")).and_then(Value::as_u64).unwrap_or(0));
        }
        Self {
            surface: PanelSurface::new(),
            caches,
            state,
            script,
            calls: Vec::new(),
            notices: Vec::new(),
            events: Rc::new(RefCell::new(Vec::new())),
            clock: spec.get("clock").and_then(Value::as_u64).unwrap_or(T0),
            jobs: VecDeque::new(),
            setup: None,
            supersede_next: false,
        }
    }

    fn panel(&self) -> Option<PickerPanel> {
        self.surface.picker().cloned()
    }

    /// The row a scenario names: an index, or a value, model id or provider.
    fn row(&self, reference: &Value) -> Option<PanelItem> {
        let panel = self.panel()?;
        match reference.as_u64() {
            Some(index) => panel.items.get(index as usize).cloned(),
            None => {
                let wanted = reference.as_str().unwrap_or_default();
                panel.items.iter().find(|row| row.item.value == wanted || row.tag_text("_modelId") == wanted || row.tag_text("_provider") == wanted).cloned()
            }
        }
    }

    fn select(&mut self, reference: &Value) {
        let Some(panel) = self.panel() else { return };
        // Node calls `panel.onSelect(item?.value, item)` whether or not a row matched; a handler that does not look at the row (the
        // agent's own panel opens its model list for anything but `off`) still runs.
        let item = self.row(reference).unwrap_or_else(|| PanelItem::new(PickerItem::new("", ""), json!({})));
        if let Some(handler) = panel.handler {
            handler.on_select(self, &item);
        }
    }

    fn cancel(&mut self) {
        if let Some(handler) = self.panel().and_then(|panel| panel.handler) {
            handler.on_cancel(self);
        }
    }

    /// The footer texts of one model row (`footerText(id)`).
    fn footer_texts(&self, model_id: &str) -> Vec<String> {
        let panel = self.panel().expect("a panel is on screen");
        let row = panel.items.iter().find(|row| row.tag_text("_modelId") == model_id).expect("the row exists");
        (panel.footer.as_ref().expect("a footer"))(Some(row))
            .into_iter()
            .map(|line| match line {
                FooterInput::Object { text, .. } => text,
                FooterInput::Plain(text) => text,
            })
            .collect()
    }
}

// ---------------------------------------------------------------------------------------------------------------- options

fn log_fn(events: &Events, entry: Value) -> PickerFn {
    let events = Rc::clone(events);
    Rc::new(move |_| events.borrow_mut().push(entry.clone()))
}

// ---------------------------------------------------------------------------------------------------------------- ported unit tests
fn model(provider: &str, id: &str) -> Value {
    json!({"provider": provider, "id": id})
}

// ---- the model picker

fn efforts() -> Value {
    json!([{"value": "low", "label": "low"}, {"value": "medium", "label": "medium"}, {"value": "high", "label": "high"}])
}

fn claude_x() -> Value {
    json!({
        "provider": "anthropic", "id": "claude-x-1", "display": "Claude X", "effortOptions": efforts(), "fastCapable": true,
        "fastEfforts": ["low", "medium"], "contextWindow": 200_000, "maxContextWindow": 1_000_000,
        "modelParameterOptions": [{"id": "thinking", "label": "Thinking", "options": [{"value": "off", "label": "Off"}, {"value": "on", "label": "On"}]}],
        "defaultModelParameters": {"thinking": "off"},
    })
}

fn claude_plain() -> Value {
    json!({"provider": "anthropic", "id": "claude-plain", "display": "Claude Plain", "contextWindow": 100_000})
}

/// A host with the models cached and `setRoute` answering true, the Node test's `createHarness`.
fn harness(models: Vec<Value>, state: Value) -> Fake {
    Fake::new(&json!({"caches": {"provider": {"models": models, "at": T0}}, "state": state, "store": {"setRoute": true}}))
}

/// Opens the model picker and selects the first provider.
fn open_provider(fake: &mut Fake, options: ModelPickerOptions) {
    open_model_picker(fake, options);
    let first = fake.row(&json!(0)).expect("a provider row");
    let handler = fake.panel().and_then(|panel| panel.handler).expect("a handler");
    handler.on_select(fake, &first);
}

fn press(fake: &mut Fake, what: &str, model_id: &str) {
    let row = fake.row(&json!(model_id));
    let handler = fake.panel().and_then(|panel| panel.handler).expect("a handler");
    match what {
        "left" => handler.on_left(fake, row.as_ref()),
        "right" => handler.on_right(fake, row.as_ref()),
        "tab" => handler.on_tab(fake, row.as_ref()),
        key => handler.on_key(fake, key, row.as_ref()),
    }
}

fn enter(fake: &mut Fake, model_id: &str) {
    fake.select(&json!(model_id));
}

fn last_route(fake: &Fake) -> Value {
    fake.calls.iter().rev().find(|call| call[0] == "setRoute").map(|call| call[1][0].clone()).expect("setRoute was called")
}

#[test]
fn enter_saves_the_selected_route_through_set_route_and_hands_the_surface_back() {
    let mut fake = harness(vec![claude_x(), claude_plain()], json!({}));
    let after_events = Rc::clone(&fake.events);
    let after: PickerFn = log_fn(&after_events, json!(["back"]));
    open_provider(&mut fake, ModelPickerOptions { on_after_select: Some(after), ..ModelPickerOptions::default() });
    press(&mut fake, "right", "claude-x-1");
    press(&mut fake, "tab", "claude-x-1");
    press(&mut fake, "c", "claude-x-1");
    enter(&mut fake, "claude-x-1");
    let routes: Vec<&Value> = fake.calls.iter().filter(|call| call[0] == "setRoute").map(|call| &call[1][0]).collect();
    assert_eq!(
        routes,
        [&json!({"provider": "anthropic", "model": "claude-x-1", "effort": "low", "contextPercent": 30, "fast": true, "modelParameters": {"thinking": "off"}})]
    );
    assert_eq!(*fake.events.borrow().last().expect("an event"), json!(["back"]));
    assert_eq!(fake.notices.last(), Some(&json!(["Model saved \u{b7} new sessions", "info"])));
    assert_eq!(fake.caches.entry(CatalogKind::Provider).at, 0, "catalog marked stale after a save");

    open_provider(&mut fake, ModelPickerOptions::default());
    enter(&mut fake, "claude-plain");
    assert_eq!(last_route(&fake), json!({"provider": "anthropic", "model": "claude-plain", "contextPercent": 100}));
}

#[test]
fn a_caller_owned_save_goes_through_on_select_route_and_reports_its_failure() {
    let mut fake = harness(vec![claude_x(), claude_plain()], json!({}));
    let saved: Rc<RefCell<Vec<(String, String, Option<String>)>>> = Rc::default();
    let log = Rc::clone(&saved);
    let on_select_route: SelectRoute = Rc::new(move |_host: &mut dyn PickerHost, route: &Value, picked: &Value, effort: &Option<String>| {
        log.borrow_mut().push((text(route, "model"), text(picked, "id"), effort.clone()));
        Err("disk full".to_owned())
    });
    let options = ModelPickerOptions {
        on_select_route: Some(on_select_route),
        current_route: Some(json!({"provider": "anthropic", "model": "claude-x-1", "effort": "medium", "fast": true})),
        ..ModelPickerOptions::default()
    };
    open_provider(&mut fake, options);
    assert_eq!(fake.footer_texts("claude-x-1")[0], "Medium Effort \u{2190}/\u{2192} To Adjust", "currentRoute seeds the effort");
    assert_eq!(fake.footer_texts("claude-x-1")[2], "Fast On \u{b7} Tab Toggle");
    enter(&mut fake, "claude-x-1");
    assert_eq!(*saved.borrow(), [("claude-x-1".to_owned(), "claude-x-1".to_owned(), Some("medium".to_owned()))]);
    assert!(fake.calls.iter().all(|call| call[0] != "setRoute"));
    assert_eq!(fake.notices.last(), Some(&json!(["Couldn\u{2019}t save model: disk full", "error"])));
}

// ---- the workflow picker

// ---- the catalog cache

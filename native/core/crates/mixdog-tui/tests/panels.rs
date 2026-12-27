//! `/doctor` over a panels host that records what it is asked.

use std::collections::HashMap;

use mixdog_tui::panels::doctor::run_doctor;
use mixdog_tui::panels::{ContextPanel, ContextWindows, PanelsHost};
use mixdog_tui::slash::host::Tone;
use mixdog_tui::surface::epoch::PanelValue;
use mixdog_tui::surface::latch::IndexModePanel;
use mixdog_tui::surface::owner::PanelSurface;
use mixdog_tui_widgets::picker::IndexMode;
use serde_json::{Value, json};

// ---------------------------------------------------------------- the host

/// A picker panel the surface can hold.
#[derive(Clone, Debug, PartialEq)]
struct Picker {
    mode: Option<IndexMode>,
}

impl PanelValue for Picker {
    fn kind(&self) -> &str {
        ""
    }
    fn title(&self) -> &str {
        ""
    }
}

impl IndexModePanel for Picker {
    fn index_mode(&self) -> Option<IndexMode> {
        self.mode
    }
    fn with_index_mode(self, mode: IndexMode) -> Self {
        Self { mode: Some(mode) }
    }
}

/// A recording host: the store answers each case scripts, and every effect lands in [`Fake::log`] in the shape
/// `record-panels.mjs` logs it.
#[derive(Default)]
struct Fake {
    surface: PanelSurface<Picker, ContextPanel, Value>,
    store: HashMap<String, Result<Value, String>>,
    windows: ContextWindows,
    log: Vec<Value>,
    calls: Vec<Value>,
    notices: Vec<Value>,
    closes: usize,
}

impl Fake {
    fn new() -> Self {
        Self::default()
    }

    fn script(&mut self, name: &str, reply: Result<Value, String>) {
        self.store.insert(name.to_owned(), reply);
    }
}

impl PanelsHost for Fake {
    type Picker = Picker;

    fn surface(&mut self) -> &mut PanelSurface<Picker, ContextPanel, Value> {
        &mut self.surface
    }

    fn store_has(&self, name: &str) -> bool {
        self.store.contains_key(name)
    }

    fn read_store(&mut self, name: &str, args: Value) -> Option<Result<Value, String>> {
        let reply = self.store.get(name)?.clone();
        self.calls.push(json!([name, args.get(0).cloned().unwrap_or(Value::Null)]));
        Some(reply)
    }

    fn clear_text_prompts(&mut self) {
        self.log.push(json!(["prompt", "provider", null]));
        self.log.push(json!(["prompt", "settings", null]));
    }

    fn close_usage_panel(&mut self) {
        self.closes += 1;
        self.surface.close_usage();
    }

    fn notify(&mut self, text: &str, tone: Tone) {
        self.notices.push(json!([text, tone.as_str()]));
    }

    fn context_windows(&self) -> ContextWindows {
        self.windows.clone()
    }
}

#[test]
fn doctor_asks_the_core_for_the_checks_and_the_report_notice() {
    let mut fake = Fake::new();
    fake.script("runDoctor", Ok(json!({ "busy": true })));
    assert_eq!(run_doctor(&mut fake), Ok(false), "a run that found another one in progress is not an error");
    assert_eq!(fake.calls, vec![json!(["runDoctor", { "notice": true }])]);
    // The desktop's words for a run that found another one in progress: before, the terminal said nothing.
    assert_eq!(fake.notices, vec![json!(["Another command is running. Try again when it finishes.", "warn"])]);
    fake.script("runDoctor", Ok(json!({ "checkedAt": 1, "summary": { "ok": 16, "warn": 0, "fail": 0 }, "checks": [] })));
    assert_eq!(run_doctor(&mut fake), Ok(true));
    assert_eq!(fake.notices.len(), 1, "a run that ran adds no notice of its own");
    fake.script("runDoctor", Err("daemon offline".to_owned()));
    assert_eq!(run_doctor(&mut fake), Err("daemon offline".to_owned()));
    // A store without the action does nothing (the optional call of the Node code).
    fake.store.remove("runDoctor");
    assert_eq!(run_doctor(&mut fake), Ok(false));
}

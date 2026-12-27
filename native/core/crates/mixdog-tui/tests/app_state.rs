//! The application state driven with a scripted store and a hand-set clock: panel ownership, the first mount (the project picker
//! present in the first frame, the onboarding verdict), the theme epoch, the setup `open` request and every path of the exit flow.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use mixdog_term::KeyFlags;
use mixdog_tui::app::clock::Clock;
use mixdog_tui::app::store::{AppStore, StoreCaller};
use mixdog_tui::app::{AppCtx, AppOptions, AppState};
use mixdog_tui::handlers::exit::ExitStep;
use mixdog_tui::slash::host::{Opener, SlashHost};
use mixdog_tui::surface::SurfaceKind;
use serde_json::{Value, json};

type Calls = Rc<RefCell<Vec<(String, Value)>>>;

/// A store that answers from a table and records what it was asked.
struct FakeStore {
    calls: Calls,
    answers: HashMap<String, Result<Value, String>>,
    state: Arc<Value>,
    onboarding_completed: bool,
    notices: Rc<RefCell<Vec<(String, String)>>>,
    caller: Option<StoreCaller>,
}

impl AppStore for FakeStore {
    fn caller(&self) -> Option<StoreCaller> {
        self.caller.clone()
    }

    fn call(&mut self, action: &str, args: &[Value]) -> Result<Value, String> {
        self.calls.borrow_mut().push((action.to_owned(), Value::Array(args.to_vec())));
        self.answers.get(action).cloned().unwrap_or(Ok(Value::Null))
    }

    fn has_method(&self, _name: &str) -> bool {
        true
    }

    fn state(&self) -> Arc<Value> {
        Arc::clone(&self.state)
    }

    fn tick(&mut self) -> bool {
        false
    }

    fn push_notice(&mut self, text: &str, level: &str) {
        self.notices.borrow_mut().push((text.to_owned(), level.to_owned()));
    }

    fn submit(&mut self, _prompt: &Value, _options: &Value) -> Result<bool, String> {
        Ok(true)
    }

    fn abort(&mut self, _options: &Value) -> Result<Value, String> {
        Ok(Value::Null)
    }

    fn restore_queued(&mut self, _current_text: &str) -> Result<Value, String> {
        Ok(Value::Null)
    }

    fn resolve_tool_approval(&mut self, _id: &str, _decision: &Value) -> Result<bool, String> {
        Ok(true)
    }

    fn onboarding_completed(&mut self) -> bool {
        self.onboarding_completed
    }

    fn dispose(&mut self, _reason: &str) -> bool {
        true
    }
}

struct Harness {
    app: AppState,
    clock: Clock,
    calls: Calls,
    notices: Rc<RefCell<Vec<(String, String)>>>,
}

impl Harness {
    fn calls_named(&self, action: &str) -> Vec<Value> {
        self.calls.borrow().iter().filter(|(name, _)| name == action).map(|(_, args)| args.clone()).collect()
    }
}

fn harness(items: usize, completed: bool, force: bool, answers: Vec<(&str, Result<Value, String>)>) -> Harness {
    harness_calling(items, completed, force, answers, None)
}

fn harness_calling(items: usize, completed: bool, force: bool, answers: Vec<(&str, Result<Value, String>)>, caller: Option<StoreCaller>) -> Harness {
    let calls: Calls = Rc::new(RefCell::new(Vec::new()));
    let notices = Rc::new(RefCell::new(Vec::new()));
    let clock = Clock::new(1_000);
    let state = json!({ "items": (0..items).map(|n| json!({ "id": format!("u{n}"), "kind": "user", "text": "hi" })).collect::<Vec<_>>(), "cwd": "C:/work" });
    let store = FakeStore {
        calls: Rc::clone(&calls),
        answers: answers.into_iter().map(|(name, answer)| (name.to_owned(), answer)).collect(),
        state: Arc::new(state),
        onboarding_completed: completed,
        notices: Rc::clone(&notices),
        caller,
    };
    let options = AppOptions { cwd: "C:/work".to_owned(), version: "1.2.3".to_owned(), force_onboarding: force, onboarding_completed: Some(completed) };
    let app = AppState::new(Box::new(store), clock.clone(), options);
    Harness { app, clock, calls, notices }
}

#[test]
fn a_session_with_items_or_the_wizard_owning_the_screen_has_no_project_picker() {
    let mut with_items = harness(2, true, false, vec![]);
    with_items.app.mount();
    assert!(with_items.app.surface.picker().is_none());

    let mut forced = harness(0, true, true, vec![]);
    forced.app.mount();
    assert!(forced.app.surface.picker().is_none());
    assert!(forced.app.onboarding_active());

    let mut unfinished = harness(0, false, false, vec![]);
    unfinished.app.mount();
    assert!(unfinished.app.surface.picker().is_none());
    assert!(unfinished.app.onboarding_active());
}

#[test]
fn the_wizard_launches_once_and_only_when_onboarding_is_not_completed() {
    let mut done = harness(0, true, false, vec![]);
    done.app.mount();
    assert!(!done.app.onboarding_active());

    let mut h = harness(0, false, false, vec![("getProviderSetup", Ok(json!({ "providers": [] })))]);
    h.app.mount();
    h.app.mount();
    assert!(h.app.onboarding_active());
    while h.app.run_background() {}
    // The first step reads the provider setup once and the welcome hint's probe reads it once (`useWelcomePromptHint`); a second
    // mount did not launch another wizard.
    assert_eq!(h.calls_named("getProviderSetup").len(), 2);
    assert!(h.app.surface.picker().is_some());
}

#[test]
fn a_setup_open_request_runs_its_command_once_per_sequence_number() {
    let mut h = harness(1, true, false, vec![("claimSetupRequest", Ok(json!({ "id": "r" })))]);
    let opened = |h: &Harness| h.calls_named("completeSetupRequest").last().expect("answered")[2]["result"]["opened"].clone();
    h.app.on_ui_open_request("r1", "theme", 1);
    assert_eq!(opened(&h), true);
    let epoch = h.app.surface.epoch().current();
    assert!(h.app.surface.picker().is_some());
    // The same request again is history.
    h.app.on_ui_open_request("r1", "theme", 1);
    assert_eq!(h.app.surface.epoch().current(), epoch);
    // A section without a slash command: connection pairing says where it lives, once per sequence number.
    h.app.on_ui_open_request("r2", "connection", 2);
    assert_eq!(opened(&h), false);
    h.app.on_ui_open_request("r2", "connection", 2);
    let pairing = ("Web-app pairing lives in the Desktop app: Settings \u{2192} Connection.".to_owned(), "info".to_owned());
    assert_eq!(h.notices.borrow().iter().filter(|notice| **notice == pairing).count(), 1, "{:?}", h.notices.borrow());
}

#[test]
fn the_exit_flushes_the_final_frame_then_disposes_then_exits_and_a_second_request_changes_nothing() {
    let mut h = harness(1, true, false, vec![]);
    assert!(!h.app.exiting());
    assert_eq!(h.app.exit_step(), ExitStep::Wait);
    h.app.request_exit();
    assert!(h.app.exiting());
    h.clock.advance(10);
    h.app.request_exit();
    assert_eq!(h.app.exit_step(), ExitStep::Wait);
    h.clock.advance(60);
    assert_eq!(h.app.exit_step(), ExitStep::Dispose);
    assert_eq!(h.app.exit_step(), ExitStep::Wait);
    h.app.dispose_settled();
    assert_eq!(h.app.exit_step(), ExitStep::Exit);
    assert_eq!(h.app.exit_step(), ExitStep::Wait);
}

#[test]
fn a_dispose_that_never_settles_is_raced_and_a_hung_exit_is_ended_by_the_hard_timer() {
    let mut raced = harness(1, true, false, vec![]);
    raced.app.request_exit();
    raced.clock.advance(60);
    assert_eq!(raced.app.exit_step(), ExitStep::Dispose);
    raced.clock.advance(350);
    assert_eq!(raced.app.exit_step(), ExitStep::Exit);

    let mut hung = harness(1, true, false, vec![]);
    hung.app.request_exit();
    hung.clock.advance(2_000);
    assert_eq!(hung.app.exit_step(), ExitStep::HardExit);
    assert_eq!(hung.app.exit_step(), ExitStep::Wait);
}

#[test]
fn a_continuation_names_its_target_and_the_app_claims_a_picker_surface_on_request() {
    let mut h = harness(1, true, false, vec![]);
    let claim = h.app.claim_surface(SurfaceKind::Picker);
    assert!(h.app.owns_surface(claim));
    let opened = SlashHost::open(&mut h.app, Opener::Theme, json!({}));
    assert!(opened.is_ok());
    // The picker opens by clearing the context panel (`surface.claim().context(null)`), which supersedes the epoch as in
    // `panel-surface.mjs`: the claim taken before the open is stale, the picker's own claim is the live one.
    assert!(!h.app.owns_surface(claim));
    let live = h.app.claim_surface(SurfaceKind::Picker);
    assert!(h.app.owns_surface(live));
    assert!(h.app.surface.picker().is_some());
}

#[test]
fn typing_a_quit_command_and_pressing_enter_starts_the_exit_and_freezes_the_prompt() {
    let mut h = harness(1, true, false, vec![]);
    h.app.chrome.tick_after_mount();
    assert!(h.app.prompt_key("/quit", &KeyFlags::default()));
    assert!(!h.app.exiting());
    let enter = KeyFlags { return_key: true, ..KeyFlags::default() };
    assert!(h.app.prompt_key("\r", &enter));
    assert!(h.app.exiting());
}

/// The model answers a `/btw` side question on a worker: asking returns at once and the answer settles the panel when it arrives.
#[test]
fn a_side_question_does_not_hold_the_loop_while_the_model_answers() {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    let (release, released) = std::sync::mpsc::channel::<()>();
    let released = Mutex::new(released);
    let caller: StoreCaller = Arc::new(move |action: &str, _args: &[Value]| {
        assert_eq!(action, "askSide");
        released.lock().unwrap().recv_timeout(Duration::from_secs(30)).map_err(|_| "never released".to_owned())?;
        Ok(json!({ "text": "because" }))
    });
    let mut h = harness_calling(1, true, false, vec![], Some(caller));
    let woken = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&woken);
    h.app.set_wake(Arc::new(move || flag.store(true, Ordering::SeqCst)));
    let started = Instant::now();
    SlashHost::btw_ask(&mut h.app, "why?");
    assert!(started.elapsed() < Duration::from_secs(5), "the ask waited for the model");
    assert!(!woken.load(Ordering::SeqCst));
    release.send(()).unwrap();
    let until = Instant::now() + Duration::from_secs(30);
    while !woken.load(Ordering::SeqCst) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(woken.load(Ordering::SeqCst), "the answer woke the loop");
    h.app.on_timers();
}

#[test]
fn lasting_only_tool_approval_labels_always_allow_blocks_y_and_sends_always() {
    struct ApprovalStore {
        state: Arc<Value>,
        resolved: Rc<RefCell<Vec<(String, Value)>>>,
    }

    impl AppStore for ApprovalStore {
        fn call(&mut self, _action: &str, _args: &[Value]) -> Result<Value, String> {
            Ok(Value::Null)
        }
        fn has_method(&self, _name: &str) -> bool {
            true
        }
        fn state(&self) -> Arc<Value> {
            Arc::clone(&self.state)
        }
        fn tick(&mut self) -> bool {
            false
        }
        fn push_notice(&mut self, _text: &str, _level: &str) {}
        fn submit(&mut self, _prompt: &Value, _options: &Value) -> Result<bool, String> {
            Ok(true)
        }
        fn abort(&mut self, _options: &Value) -> Result<Value, String> {
            Ok(Value::Null)
        }
        fn restore_queued(&mut self, _current_text: &str) -> Result<Value, String> {
            Ok(Value::Null)
        }
        fn resolve_tool_approval(&mut self, id: &str, decision: &Value) -> Result<bool, String> {
            self.resolved.borrow_mut().push((id.to_owned(), decision.clone()));
            Ok(true)
        }
        fn onboarding_completed(&mut self) -> bool {
            true
        }
        fn dispose(&mut self, _reason: &str) -> bool {
            true
        }
    }

    let resolved = Rc::new(RefCell::new(Vec::new()));
    let state = Arc::new(json!({
        "sessionId": "s-acp",
        "items": [{ "id": "u1", "kind": "user", "text": "run shell" }],
        "toolApproval": {
            "id": "apr-1",
            "kind": "approval",
            "name": "shell",
            "lastingOnly": true,
            "remember": ["always"]
        }
    }));
    let options = AppOptions { cwd: "C:/work".to_owned(), version: "1.2.3".to_owned(), force_onboarding: false, onboarding_completed: Some(true) };
    let mut app = AppState::new(Box::new(ApprovalStore { state, resolved: Rc::clone(&resolved) }), Clock::new(1_000), options);
    app.chrome.update(80, 30);
    app.mount();
    app.chrome.tick_after_mount();
    let (grid, _) = app.render_frame(80, 30);
    let screen = (0..grid.height).map(|y| grid.row_text(y)).collect::<Vec<_>>().join("\n");
    assert!(screen.contains("Always allow"), "lastingOnly picker must show Always allow:\n{screen}");
    assert!(!screen.contains("Approve once"), "lastingOnly picker must not show Approve once:\n{screen}");

    // Quick `y` shortcut must not resolve a lasting-only approval.
    app.on_key("y", &KeyFlags::default());
    assert!(resolved.borrow().is_empty(), "y shortcut must not approve lastingOnly: {:?}", resolved.borrow());

    // Explicitly moving to Always allow and pressing Enter sends remember: "always".
    app.on_key("", &KeyFlags { down_arrow: true, ..KeyFlags::default() });
    app.on_key("", &KeyFlags { return_key: true, ..KeyFlags::default() });
    assert_eq!(*resolved.borrow(), vec![("apr-1".to_owned(), json!({ "approved": true, "reason": "approved by user", "remember": "always" }))]);
}

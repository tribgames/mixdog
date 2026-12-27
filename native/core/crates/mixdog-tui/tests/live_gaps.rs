//! What the running application draws and takes beyond the pickers and the prompt box, driven through [`AppState`] with a scripted
//! store: the spinner row, the text-entry prompts, the ctrl+wheel zoom passthrough, a paste that reads on a worker, the soft-wrap
//! flags of a selection, the history paging inside a scroll, and the session thread id of `toggleVoice`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use mixdog_term::KeyFlags;
use mixdog_tui::app::clock::Clock;
use mixdog_tui::app::store::AppStore;
use mixdog_tui::app::{AppOptions, AppState};
use mixdog_tui::handlers::draft_flow::cancel_provider_prompt;
use mixdog_tui::handlers::host::GlobalKeyHost;
use mixdog_tui::slash::host::{PromptSurface, SlashHost, TextPrompt};
use serde_json::{Value, json};

type Calls = Rc<RefCell<Vec<(String, Value)>>>;

struct FakeStore {
    calls: Calls,
    answers: HashMap<String, Result<Value, String>>,
    state: Arc<Value>,
}

impl AppStore for FakeStore {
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

    fn resolve_tool_approval(&mut self, _id: &str, _decision: &Value) -> Result<bool, String> {
        Ok(true)
    }

    fn onboarding_completed(&mut self) -> bool {
        true
    }

    fn dispose(&mut self, _reason: &str) -> bool {
        true
    }
}

struct Harness {
    app: AppState,
    calls: Calls,
}

impl Harness {
    fn calls_named(&self, action: &str) -> Vec<Value> {
        self.calls.borrow().iter().filter(|(name, _)| name == action).map(|(_, args)| args.clone()).collect()
    }

    fn screen(&mut self) -> Vec<String> {
        let (grid, _) = self.app.render_frame(100, 30);
        (0..grid.height).map(|y| grid.row_text(y)).collect()
    }
}

fn harness(state: Value, answers: Vec<(&str, Result<Value, String>)>) -> Harness {
    let calls: Calls = Rc::new(RefCell::new(Vec::new()));
    let store =
        FakeStore { calls: Rc::clone(&calls), answers: answers.into_iter().map(|(name, answer)| (name.to_owned(), answer)).collect(), state: Arc::new(state) };
    let options = AppOptions { cwd: "C:/work".to_owned(), version: "1.2.3".to_owned(), force_onboarding: false, onboarding_completed: Some(true) };
    let clock = Clock::new(1_000);
    let mut app = AppState::new(Box::new(store), clock.clone(), options);
    app.chrome.update(100, 30);
    app.mount();
    app.chrome.tick_after_mount();
    Harness { app, calls }
}

fn session_state(extra: Value) -> Value {
    let mut state = json!({ "items": [{ "id": "u0", "kind": "user", "text": "hi" }], "cwd": "C:/work", "provider": "anthropic", "model": "m" });
    if let (Some(target), Some(extra)) = (state.as_object_mut(), extra.as_object()) {
        target.extend(extra.clone());
    }
    state
}

fn key() -> KeyFlags {
    KeyFlags::default()
}

fn escape() -> KeyFlags {
    KeyFlags { escape: true, ..KeyFlags::default() }
}

#[test]
fn the_api_key_prompt_takes_typing_masks_it_and_escape_cancels_the_login() {
    let mut h = harness(session_state(json!({})), vec![]);
    let mut prompt = TextPrompt::new("api-key");
    prompt.label = "OpenAI".to_owned();
    h.app.set_prompt(PromptSurface::Provider, Some(prompt));
    for letter in ["s", "k", "-", "1"] {
        h.app.on_key(letter, &key());
    }
    let rows = h.screen();
    let at = rows.iter().find(|row| row.contains("API key >")).unwrap_or_else(|| panic!("no key prompt\n{}", rows.join("\n")));
    assert_eq!(at.matches('*').count(), 4, "four masked characters: {at:?}");
    assert!(!rows.iter().any(|row| row.contains("sk-1")), "the key is not on screen");
    h.app.on_key("", &KeyFlags { backspace: true, ..KeyFlags::default() });
    h.app.prompt_paste("abc");
    let rows = h.screen();
    let at = rows.iter().find(|row| row.contains("API key >")).expect("the key prompt");
    assert_eq!(at.matches('*').count(), 3 + 3, "a paste is inserted as text: {at:?}");
    h.app.on_key("", &escape());
    assert!(h.app.provider_prompt_value().is_none(), "Escape closes the prompt");
}

#[test]
fn the_context_usage_and_btw_panels_are_drawn_when_their_command_runs_and_escape_closes_each() {
    let context = json!({ "contextWindow": 1000, "inspection": {
        "revision": "a",
        "categories": [{ "key": "system", "label": "System prompt", "tokens": 20 }],
        "entries": [],
    } });
    let usage = json!({ "title": "Provider Quotas", "rows": [{ "id": "a", "label": "Anthropic", "status": "checking" }] });
    let answers = vec![("contextStatus", Ok(context)), ("getUsageDashboard", Ok(usage)), ("askSide", Ok(json!({ "text": "because" })))];
    let mut h = harness(session_state(json!({})), answers);
    for (command, shown) in [("/context", "System prompt"), ("/usage", "Anthropic"), ("/btw why?", "because")] {
        h.app.prompt_paste(command);
        h.app.on_key("", &KeyFlags { return_key: true, ..KeyFlags::default() });
        while h.app.run_background() {}
        let rows = h.screen().join("\n");
        assert!(rows.contains(shown), "{command} draws its panel\n{rows}");
        h.app.on_key("", &escape());
        let rows = h.screen().join("\n");
        assert!(!rows.contains(shown), "Escape closes {command}\n{rows}");
    }
}

#[test]
fn escaping_an_oauth_code_prompt_cancels_the_flow_in_the_core() {
    let mut h = harness(session_state(json!({})), vec![]);
    let mut prompt = TextPrompt::new("oauth-code");
    prompt.label = "Sign in".to_owned();
    prompt.fields.insert("_login".to_owned(), json!("flow-1"));
    prompt.fields.insert("_cancelReturn".to_owned(), json!(true));
    h.app.set_prompt(PromptSurface::Provider, Some(prompt));
    cancel_provider_prompt(&mut h.app);
    assert_eq!(h.calls_named("cancelOAuthProviderLogin"), vec![json!(["flow-1"])]);
    assert!(h.app.provider_prompt_value().is_none());
}

#[test]
fn a_paste_that_names_an_image_file_is_read_on_a_worker_and_lands_when_it_is_done() {
    let mut h = harness(session_state(json!({})), vec![]);
    let pasted = "C:/no/such/folder/shot.png";
    h.app.prompt_paste(pasted);
    // The loop was not held: the answer is pending and the draft has not changed.
    assert!(h.app.paste_pending(), "the read is on a worker");
    assert_eq!(h.app.prompt.value, "");
    for _ in 0..400 {
        h.app.on_timers();
        if !h.app.paste_pending() {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(!h.app.paste_pending(), "the worker answered");
    // The file does not exist: the text that was pasted stays.
    assert_eq!(h.app.prompt.value, pasted);
}

#[test]
fn scrolling_past_the_oldest_loaded_row_pages_the_history_through_the_store_inside_the_scroll() {
    let mut h = harness(session_state(json!({ "transcriptHistoryBefore": true })), vec![("restoreOlderTranscript", Ok(json!(true)))]);
    h.screen();
    GlobalKeyHost::scroll_transcript_rows(&mut h.app, 5);
    assert_eq!(h.calls_named("restoreOlderTranscript").len(), 1, "one page of older history was asked for");
    assert!(h.calls_named("restoreNewerTranscript").is_empty());
}

//! The skills reserved for the user that the user invoked in a conversation, each with the turn that invoked it: the model
//! may load such a skill while one of those turns is in the conversation. A compaction keeps them; a clear forgets them
//! all, a rewind or an undo those of the turns it takes.

use mixdog_store::schema::record::Header;
use mixdog_store::schema::record::HeaderChange;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

/// The header key of the user's invocations.
pub const USER_INVOKED_KEY: &str = "userInvokedSkills";

/// Each invocation `header` keeps, as `(skill, turn)`.
fn grants(header: &Header) -> impl Iterator<Item = (&str, &str)> {
    header
        .get(USER_INVOKED_KEY)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|grant| Some((grant.get("name")?.as_str()?, grant.get("turn")?.as_str()?)))
}

fn kept<'a>(grants: impl IntoIterator<Item = (&'a str, &'a str)>) -> HeaderChange {
    let list: Vec<Value> = grants.into_iter().map(|(name, turn)| json!({ "name": name, "turn": turn })).collect();
    if list.is_empty() {
        return HeaderChange { unset: vec![USER_INVOKED_KEY.to_owned()], ..HeaderChange::default() };
    }
    let mut set = Map::new();
    set.insert(USER_INVOKED_KEY.to_owned(), Value::Array(list));
    HeaderChange { set, ..HeaderChange::default() }
}

/// The skills the user invoked in the conversation `header` holds, once each.
pub fn invoked(header: &Header) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for (name, _) in grants(header) {
        if !names.iter().any(|known| known == name) {
            names.push(name.to_owned());
        }
    }
    names
}

/// The change that records the user's invocation of `name` in `turn`; an empty one when it is recorded already.
pub fn recorded(header: &Header, name: &str, turn: &str) -> HeaderChange {
    if grants(header).any(|grant| grant == (name, turn)) {
        return HeaderChange::default();
    }
    kept(grants(header).chain([(name, turn)]))
}

/// The change a rewind makes of the invocations: those of the turns it takes (`cut`) go; `None` when it takes none.
pub(crate) fn after_rewind(header: &Header, cut: &dyn Fn(Option<&str>) -> bool) -> Option<HeaderChange> {
    grants(header).any(|(_, turn)| cut(Some(turn))).then(|| kept(grants(header).filter(|(_, turn)| !cut(Some(turn)))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(grants: Value) -> Header {
        let mut header = Header::new();
        header.insert(USER_INVOKED_KEY.to_owned(), grants);
        header
    }

    fn applied(mut header: Header, change: &HeaderChange) -> Header {
        for key in &change.unset {
            header.shift_remove(key);
        }
        for (key, value) in &change.set {
            header.insert(key.clone(), value.clone());
        }
        header
    }

    /// An invocation is kept once per skill and turn; a skill invoked in two turns is listed once.
    #[test]
    fn an_invocation_is_recorded_once_per_turn() {
        let one = applied(Header::new(), &recorded(&Header::new(), "deploy", "turn_a"));
        assert_eq!(recorded(&one, "deploy", "turn_a"), HeaderChange::default());
        let two = applied(one.clone(), &recorded(&one, "deploy", "turn_b"));
        assert_eq!(two[USER_INVOKED_KEY], json!([{ "name": "deploy", "turn": "turn_a" }, { "name": "deploy", "turn": "turn_b" }]));
        assert_eq!(invoked(&two), ["deploy"]);
    }

    /// A rewind forgets the invocations of the turns it takes and keeps the others; one that takes none changes nothing.
    #[test]
    fn a_rewind_forgets_the_invocations_of_the_turns_it_takes() {
        let both = header(json!([{ "name": "deploy", "turn": "turn_a" }, { "name": "ship", "turn": "turn_b" }]));
        assert_eq!(after_rewind(&both, &|turn| turn == Some("turn_c")), None);
        let later = applied(both.clone(), &after_rewind(&both, &|turn| turn == Some("turn_b")).expect("a change"));
        assert_eq!(invoked(&later), ["deploy"]);
        let none = applied(both.clone(), &after_rewind(&both, &|_| true).expect("a change"));
        assert!(!none.contains_key(USER_INVOKED_KEY) && invoked(&none).is_empty());
    }

    /// A rewind to the prompt of the turn a skill was invoked in forgets that invocation and keeps the one of an earlier
    /// turn; a clear forgets them all.
    #[tokio::test(start_paused = true)]
    async fn a_rewind_forgets_the_invocations_of_the_turns_it_takes_and_a_clear_all() {
        use mixdog_core_api::ThreadHandle;

        use crate::eventually_on;
        use crate::session::SessionDirectory;
        use crate::session::testing::Rig;
        use crate::session::tests::{echo, request, rows, settled_idle, start_thread, turn};

        let rig = Rig::new();
        rig.set_script(echo());
        let directory = SessionDirectory::new(rig.deps());
        let handle = start_thread(&directory).await;
        turn(&handle, "first", "op-1").await;
        eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
        turn(&handle, "second", "op-2").await;
        eventually_on!(&[&handle.cell.stepped], || (settled_idle(&handle) && rows(&handle).len() == 4).then_some(())).await;
        let items = handle.cell.view.load_full().items.clone();
        let turns: Vec<Option<String>> =
            items.iter().map(|item| crate::session::view::meta(item).turn_id.as_ref().map(|turn| turn.as_str().to_owned())).collect();
        let turn_of = |at: usize| turns[at].clone().expect("a row of a turn");
        for (name, turn) in [("deploy", turn_of(1)), ("ship", turn_of(3))] {
            directory.update_header(&handle.id, Box::new(move |header| recorded(header, name, &turn))).await.expect("recorded");
        }
        let held = || invoked(&handle.cell.header.load());
        eventually_on!(&[&handle.cell.stepped], || (held() == ["deploy", "ship"]).then_some(())).await;

        let second = items[2].id().clone();
        handle.request(request("thread/rewind", json!({ "threadId": handle.id, "opId": "op-3", "itemId": second }), "op-3")).await.expect("rewind");
        eventually_on!(&[&handle.cell.stepped], || (settled_idle(&handle) && rows(&handle).len() == 2).then_some(())).await;
        assert_eq!(held(), ["deploy"], "the rewound turn's invocation went, the earlier one stayed: rows of turns {turns:?}");

        handle.request(request("thread/clear", json!({ "threadId": handle.id, "opId": "op-4" }), "op-4")).await.expect("clear");
        eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
        assert!(held().is_empty(), "a clear forgets every invocation: {:?}", handle.cell.header.load().get(USER_INVOKED_KEY));
        directory.shutdown().await;
    }

    /// The user invokes a skill reserved for them in a prompt that a Stop hands back before the model said anything: the prompt
    /// leaves the conversation, and so does its invocation.
    #[tokio::test(start_paused = true)]
    async fn a_prompt_a_stop_hands_back_takes_its_invocations_along() {
        use std::sync::Arc;

        use mixdog_core_api::ThreadHandle;
        use mixdog_core_api::thread::Stop;

        use crate::eventually_on;
        use crate::session::SessionDirectory;
        use crate::session::seams::RunOutcome;
        use crate::session::testing::Rig;
        use crate::session::tests::{connection, settled_idle, start_thread, turn};

        let rig = Rig::new();
        rig.set_script(Arc::new(|run| {
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                run.cancel.cancelled().await;
                RunOutcome::Interrupted
            })
        }));
        let directory = SessionDirectory::new(rig.deps());
        let handle = start_thread(&directory).await;
        turn(&handle, "deploy it", "op-1").await;
        let running = eventually_on!(&[&handle.cell.stepped], || handle.cell.run.load_full()).await.turn.as_str().to_owned();
        directory.update_header(&handle.id, Box::new(move |header| recorded(header, "deploy", &running))).await.expect("recorded");
        let held = || invoked(&handle.cell.header.load());
        eventually_on!(&[&handle.cell.stepped], || (held() == ["deploy"]).then_some(())).await;

        let stopped = handle.stop(Stop { turn: None, restore_prompt: None, submission_id: None, ctx: connection() }).await.expect("stop");
        assert_eq!(stopped["restoreText"], json!("deploy it"), "the prompt is handed back: {stopped}");
        eventually_on!(&[&handle.cell.stepped], || (settled_idle(&handle) && held().is_empty()).then_some(())).await;
        directory.shutdown().await;
    }
}

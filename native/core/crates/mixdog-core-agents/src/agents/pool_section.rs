//! The `agentPool` app section (SPEC R14, desktop-services.md §9): the rows `agent/pool/list`
//! answers, pushed after every status signal (`changed`, the agent-status listener's wake) and only
//! when they differ from the last rows pushed. Nothing polls; a burst of signals is one `Notify`
//! permit, so a listing that is running when more signals arrive is followed by exactly one more.
//! A listing that fails is not pushed: the section keeps the last good rows.
//! A push tells the rows that changed beside the whole list, for the clients that fold them.

use std::sync::Arc;

use mixdog_core_api::state::RowsChange;
use mixdog_core_api::state::SectionChange;
use mixdog_core_api::state::StatePublisher;
use mixdog_core_base::state::change_of;
use mixdog_protocol::SectionName;
use mixdog_protocol::SectionPatch;
use mixdog_rt::CancellationToken;
use mixdog_rt::TaskClass;
use serde_json::Value;
use tokio::sync::Notify;

use super::pool_list::AgentPool;

/// The rows last pushed, and the section value they were pushed as.
type Pushed = (Vec<Value>, SectionChange);

/// One listing: pushed when it differs from `last`.
pub(super) async fn pass(pool: &AgentPool, last: &mut Option<Pushed>, publisher: &dyn StatePublisher) {
    let Ok(rows) = pool.list().await else { return };
    push(rows, last, publisher);
}

fn push(rows: Vec<Value>, last: &mut Option<Pushed>, publisher: &dyn StatePublisher) {
    if last.as_ref().is_some_and(|(before, _)| *before == rows) {
        return;
    }
    let change = change_of(&rows);
    if let (Some((before, SectionChange::Set(from))), SectionChange::Set(value)) = (&*last, &change)
        && let Some(patch) = SectionPatch::between(before, &rows, "sessionId")
    {
        publisher.publish_rows(SectionName::AgentPool, None, value.clone(), RowsChange { from: from.clone(), patch });
    } else {
        publisher.publish(SectionName::AgentPool, None, change.clone());
    }
    *last = Some((rows, change));
}

/// Starts the task that keeps the `agentPool` section pushed: one listing at start, then one per
/// wake of `changed`.
pub fn spawn_pool_section(pool: Arc<AgentPool>, changed: Arc<Notify>, publisher: Arc<dyn StatePublisher>, cancel: CancellationToken) {
    mixdog_rt::spawn("agent-pool-section", TaskClass::Work, async move {
        let mut last: Option<Pushed> = None;
        loop {
            pass(&pool, &mut last, &*publisher).await;
            tokio::select! {
                () = cancel.cancelled() => return,
                () = changed.notified() => {}
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::mock::MockStatePublisher;
    use serde_json::json;

    use super::*;

    fn row(id: &str, progress: u64) -> Value {
        json!({ "sessionId": id, "tag": "a tag", "progressAt": progress })
    }

    fn changes(publisher: &MockStatePublisher) -> Vec<SectionChange> {
        publisher.published().into_iter().map(|(_, _, change)| change).collect()
    }

    /// The first rows are pushed whole; a change is pushed whole with the rows that changed, made of the value pushed before it;
    /// the same rows are not pushed.
    #[test]
    fn a_change_is_pushed_with_the_rows_that_changed() {
        let (publisher, mut last) = (MockStatePublisher::default(), None);
        let (first, next) = (vec![row("a", 1), row("b", 1)], vec![row("a", 1), row("b", 2)]);
        for rows in [&first, &first, &next] {
            push(rows.clone(), &mut last, &publisher);
        }
        assert_eq!(changes(&publisher), [change_of(&first), change_of(&next)]);
        let [rows] = &publisher.rows()[..] else { panic!("one push tells its rows") };
        assert_eq!(SectionChange::Set(rows.from.clone()), change_of(&first));
        assert_eq!(serde_json::to_value(&rows.patch).unwrap(), json!({ "base": 0, "rows": [{ "at": 1, "set": { "progressAt": 2 } }] }));
    }

    /// Rows too large to be carried inline are told by a stub, and the ones after a stub whole: neither has a value to patch.
    #[test]
    fn a_list_beside_a_stub_is_told_without_rows() {
        let (publisher, mut last) = (MockStatePublisher::default(), None);
        let (small, large) = (vec![row("a", 1)], vec![row(&"a".repeat(mixdog_protocol::INLINE_MAX), 1)]);
        for rows in [&small, &large, &small] {
            push(rows.clone(), &mut last, &publisher);
        }
        assert_eq!(changes(&publisher), [change_of(&small), SectionChange::Stub { count: 1 }, change_of(&small)]);
        assert_eq!(publisher.rows(), []);
    }
}

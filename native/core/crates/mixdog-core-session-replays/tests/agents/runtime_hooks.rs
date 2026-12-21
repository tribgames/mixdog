//! The hub through its public path: a runtime that starts before the section feed is bound holds no copies, and a late stop
//! of a thread's previous runtime leaves the reopened runtime's copies.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_app_protocol::v2::thread::ThreadApprovals;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_ports::ports::threads::{FencedPatch, HeaderStored, HeaderWrite, RunFence, Section, ThreadState, held_of, patch_at_rest};
use mixdog_core_session::session::delegated_host::{Answered, Delegated, DelegatedApprovalHost};
use mixdog_core_session::session::runtime_hooks::{HandoffQuestionsHub, RuntimeHooks};
use mixdog_store::schema::record::Header;
use mixdog_tools::orch::util::PortError;
use serde_json::{Map, Value, json};

/// A section feed that takes handoff questions and nothing else.
struct Feed;

#[async_trait]
impl ThreadState for Feed {
    async fn header(&self, _: &ThreadId) -> Result<Header, PortError> {
        unreachable!("the hub only publishes sections")
    }
    async fn patch_header(&self, _: &ThreadId, _: Map<String, Value>, _: Vec<String>) -> Result<(), PortError> {
        unreachable!("the hub only publishes sections")
    }
    async fn patch_header_at(
        &self,
        thread: &ThreadId,
        at: &RunFence,
        expect: Map<String, Value>,
        set: Map<String, Value>,
        unset: Vec<String>,
    ) -> Result<FencedPatch, PortError> {
        patch_at_rest(self, thread, at, expect, set, unset).await
    }
    async fn patch_header_if(
        &self,
        _: &ThreadId,
        _: Map<String, Value>,
        _: Map<String, Value>,
        _: Vec<String>,
    ) -> Result<Option<Map<String, Value>>, PortError> {
        unreachable!("the hub only publishes sections")
    }
    async fn store_header(&self, thread: &ThreadId, write: HeaderWrite) -> HeaderStored {
        HeaderStored::of_patch(self.patch_header(thread, write.set, write.unset).await)
    }
    fn log_identity(&self, _: &ThreadId) -> Option<String> {
        None
    }
    /// This fake holds nothing but the header it answers.
    async fn held_fields(&self, thread: &ThreadId, keys: &'static [&'static str]) -> Result<Map<String, Value>, PortError> {
        Ok(held_of(&self.header(thread).await?, keys))
    }
    async fn publish(&self, _: &ThreadId, section: Section) -> Result<(), PortError> {
        let Section::Approvals(ThreadApprovals { handoff_questions: Some(_), .. }) = section else { panic!("only handoff questions are published") };
        Ok(())
    }
}

fn question(id: &str, to: &str) -> Delegated {
    Delegated {
        id: id.into(),
        session_id: to.into(),
        request: json!({ "id": id, "kind": "question", "sessionId": "task" }),
        answer: Arc::new(|answered: &Answered| answered.approved),
    }
}

#[tokio::test]
async fn a_runtime_that_starts_before_the_feed_is_bound_holds_nothing() {
    let host = DelegatedApprovalHost::new();
    let hub = HandoffQuestionsHub::new(host.clone());
    hub.started(&ThreadId::from("home".to_owned()), 1);
    host.delegate_approval(question("q1", "home"));
    assert!(host.delegated_approvals_for("home").len() == 1);
    assert_eq!(hub.finish_question(&ThreadId::from("home".to_owned()), "q1", &Answered::default()), None);
}

/// A thread closed and reopened at once: the new runtime starts before the old one's stop lands. That stop names the old runtime
/// and leaves the reopened one's questions; its own stop drops them.
#[tokio::test]
async fn a_late_stop_of_the_previous_runtime_keeps_the_reopened_runtimes_questions() {
    let host = DelegatedApprovalHost::new();
    let hub = HandoffQuestionsHub::new(host.clone());
    hub.bind(Arc::new(Feed)).ok().unwrap();
    let thread = ThreadId::from("home".to_owned());
    hub.started(&thread, 1);
    hub.started(&thread, 2);
    hub.stopped(&thread, 1);
    host.delegate_approval(question("q1", "home"));
    let answered = Answered { approved: true, ..Answered::default() };
    assert_eq!(hub.finish_question(&thread, "q1", &answered), Some(true), "the reopened runtime still shows its questions");
    hub.stopped(&thread, 2);
    host.delegate_approval(question("q2", "home"));
    assert_eq!(hub.finish_question(&thread, "q2", &answered), None, "its own stop drops them");
}

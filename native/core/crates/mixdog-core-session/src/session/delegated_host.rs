use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

use futures::future::BoxFuture;
use mixdog_core_api::CoreError;
use mixdog_core_api::thread::Decision;
use mixdog_core_base::rooms::ids::room_member_of_session;
use mixdog_services::bots::delivery::queue::Handoffs;
use serde_json::Value;

use super::seams::RoomMemberEvents;

/// `answer(...finishArgs) → boolean` of a delegated request: takes a copy's answer to its owner, which decides it as an answer of its
/// own card (the request it names is the owner's, whatever the copy's was); false when the owner had already settled it.
pub type Answer = Arc<dyn Fn(Decision) -> BoxFuture<'static, Result<bool, CoreError>> + Send + Sync>;
/// `copyFor(chat, { title })`: the request as that chat shows it.
pub type CopyFor = Arc<dyn Fn(&str, &str) -> Value + Send + Sync>;

/// `{ id, sessionId, request, answer }`: `session_id` is the conversation that shows it.
#[derive(Clone)]
pub struct Delegated {
    pub id: String,
    pub session_id: String,
    pub request: Value,
    pub answer: Answer,
}

/// One session runtime's approval queue (`registerApprovalQueue`). It is called with the host's registry locked, so that what it holds
/// follows the pending list step by step: an implementation never calls back into the host.
pub trait ApprovalQueue: Send + Sync {
    fn session_id(&self) -> String;
    fn disposed(&self) -> bool;
    fn offer(&self, delegated: &Delegated);
    /// `result`: `{ approved, device, record }`, which lets a copy say who answered.
    fn withdraw(&self, id: &str, result: Option<&Value>);
}

struct Handoff {
    run_id: String,
    session_id: String,
    surface_session_id: String,
    title: String,
}

struct Pending {
    asked: Delegated,
    /// `delegateToHandoffs`: the request as each chat shows it, and the copies now held.
    handoff: Option<(CopyFor, Vec<Delegated>)>,
}

impl Pending {
    /// The request in each chat that shows it.
    fn copies(&self) -> &[Delegated] {
        self.handoff.as_ref().map_or(std::slice::from_ref(&self.asked), |(_, copies)| copies)
    }
}

#[derive(Default)]
struct Registry {
    queues: Vec<Arc<dyn ApprovalQueue>>,
    pending: Vec<Pending>,
    handoffs: Vec<Handoff>,
    /// The run ids whose hand-off ended, with the session the work was handed to when the end or the note of it says.
    ended: Vec<(String, Option<String>)>,
}

/// The requests that wait and the chats they are shown in. A chat that is not loaded has no queue to offer its copy to: the copy waits
/// here, is answered from here ([`Self::answer_of`]), and is offered once the chat loads ([`Self::register_queue`]).
#[derive(Default)]
pub struct DelegatedApprovalHost {
    registry: Mutex<Registry>,
    rooms: OnceLock<Weak<dyn RoomMemberEvents>>,
}

/// The report-watch store's [`Handoffs`] over the one host: a watch added is `noteHandoff`, a watch
/// gone is `endHandoff` (`RoutineResultQueue::new(.., handoffs)`).
pub struct HostHandoffs(Arc<DelegatedApprovalHost>);

impl HostHandoffs {
    pub fn new(host: Arc<DelegatedApprovalHost>) -> Arc<Self> {
        Arc::new(Self(host))
    }
}

impl Handoffs for HostHandoffs {
    fn note(&self, watch: &Value) {
        self.0.note_handoff(watch);
    }

    fn end(&self, run_id: &str) {
        self.0.end_handoff(run_id);
    }

    fn end_watch(&self, watch: &Value) {
        match (watch.get("runId"), watch.get("taskSessionId")) {
            (Some(run_id), Some(task)) if !falsy(Some(run_id)) && !falsy(Some(task)) => self.0.end_handoff_of(&js_string(run_id), Some(js_string(task))),
            (Some(run_id), _) if !falsy(Some(run_id)) => self.0.end_handoff(&js_string(run_id)),
            _ => {}
        }
    }
}

/// A JS falsy `Value` (`!value`).
fn falsy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => true,
        Some(Value::String(text)) => text.is_empty(),
        Some(Value::Number(number)) => number.as_f64().is_some_and(|number| number == 0.0 || number.is_nan()),
        Some(_) => false,
    }
}

/// `String(value)` for what a watch carries.
fn js_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "null".to_owned(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        other => other.to_string(),
    }
}

impl DelegatedApprovalHost {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Binds the rooms, which show what waits for a member whether or not the member's chat is loaded; a second bind is refused.
    pub fn bind_rooms(&self, rooms: &Arc<dyn RoomMemberEvents>) -> Result<(), Weak<dyn RoomMemberEvents>> {
        self.rooms.set(Arc::downgrade(rooms))
    }

    fn lock(&self) -> MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// `handoffChatsOf(sessionId)`: the chats with a live hand-off to `session_id`, each once (in
    /// noting order) with the name its latest hand-off gave the session.
    pub fn handoff_chats_of(&self, session_id: &str) -> Vec<(String, String)> {
        chats_of(&self.lock(), session_id)
    }

    /// `noteHandoff`: chat `homeSessionId` handed session `taskSessionId` work (`title`: the target's
    /// name in that chat) under report watch `runId`.
    pub fn note_handoff(&self, watch: &Value) {
        let field = |name: &str| watch.get(name);
        let (run_id, task, home) = (field("runId"), field("taskSessionId"), field("homeSessionId"));
        if falsy(run_id) || falsy(task) || falsy(home) || task == home {
            return;
        }
        let (run_id, task) = (js_string(run_id.unwrap_or(&Value::Null)), js_string(task.unwrap_or(&Value::Null)));
        let moved = {
            let mut registry = self.lock();
            if let Some((_, known)) = registry.ended.iter_mut().find(|(ended, _)| *ended == run_id) {
                // A note that follows its end learns whose session the end belongs to.
                known.get_or_insert(task);
                return;
            }
            let handoff = Handoff {
                run_id: run_id.clone(),
                session_id: task.clone(),
                surface_session_id: js_string(home.unwrap_or(&Value::Null)),
                title: if falsy(field("title")) { String::new() } else { js_string(field("title").unwrap_or(&Value::Null)) },
            };
            // `Map.set` on a known key keeps its place.
            match registry.handoffs.iter().position(|held| held.run_id == run_id) {
                Some(at) => registry.handoffs[at] = handoff,
                None => registry.handoffs.push(handoff),
            }
            registry.sync_copies(&task)
        };
        self.tell_rooms(&moved);
    }

    /// `endHandoff`: the report watch `run_id` is gone, so its hand-off ends for good.
    pub fn end_handoff(&self, run_id: &str) {
        self.end_handoff_of(run_id, None);
    }

    /// `endHandoff` of a watch that names its task session (`task`): the end is remembered until that session ends.
    pub fn end_handoff_of(&self, run_id: &str, task: Option<String>) {
        let moved = {
            let mut registry = self.lock();
            let held = registry.handoffs.iter().position(|held| held.run_id == run_id);
            let task = task.or_else(|| held.map(|at| registry.handoffs[at].session_id.clone()));
            match registry.ended.iter_mut().find(|(ended, _)| ended == run_id) {
                Some((_, known)) => *known = known.take().or(task),
                None => registry.ended.push((run_id.to_owned(), task)),
            }
            let Some(at) = held else { return };
            let task = registry.handoffs.remove(at).session_id;
            registry.sync_copies(&task)
        };
        self.tell_rooms(&moved);
    }

    /// The session `session_id` ended: the hand-offs of work given to it that ended are no longer remembered as ended.
    pub fn session_ended(&self, session_id: &str) {
        self.lock().ended.retain(|(_, task)| task.as_deref() != Some(session_id));
    }

    #[cfg(any(test, feature = "test-support"))]
    #[cfg_attr(not(test), allow(dead_code, reason = "used by this crate's unit tests"))]
    fn ended_held(&self) -> usize {
        self.lock().ended.len()
    }

    /// `registerApprovalQueue`: the queue is offered every request waiting for its chat, and each that comes until it is
    /// unregistered. The returned handle's `unregister` is Node's returned function.
    pub fn register_queue(&self, queue: Arc<dyn ApprovalQueue>) -> QueueHandle {
        let mut registry = self.lock();
        registry.queues.push(queue.clone());
        for copy in registry.waiting_for(&queue.session_id()) {
            queue.offer(copy);
        }
        drop(registry);
        QueueHandle { queue }
    }

    /// `Set.delete`: whether the queue was still registered.
    pub fn unregister_queue(&self, handle: &QueueHandle) -> bool {
        let mut registry = self.lock();
        let before = registry.queues.len();
        registry.queues.retain(|held| !Arc::ptr_eq(held, &handle.queue));
        registry.queues.len() != before
    }

    /// `delegateApproval`: show `delegated` in its top-level conversation, now or once it loads.
    pub fn delegate_approval(&self, delegated: Delegated) {
        {
            let mut registry = self.lock();
            put_pending(&mut registry, Pending { asked: delegated.clone(), handoff: None });
            registry.offer(&delegated);
        }
        self.tell_rooms(&[delegated]);
    }

    /// `delegateToHandoffs`: a top-level session's request that every chat handing it work shows too,
    /// now and while it waits.
    pub fn delegate_to_handoffs(&self, asked: Delegated, copy_for: CopyFor) {
        let session = asked.session_id.clone();
        let moved = {
            let mut registry = self.lock();
            put_pending(&mut registry, Pending { asked, handoff: Some((copy_for, Vec::new())) });
            registry.sync_copies(&session)
        };
        self.tell_rooms(&moved);
    }

    /// `withdrawDelegatedApproval`: the owner settled `id`, so every copy goes away.
    pub fn withdraw_delegated_approval(&self, id: &str, result: Option<&Value>) {
        let settled = {
            let mut registry = self.lock();
            let Some(at) = registry.pending.iter().position(|held| held.asked.id == id) else { return };
            for queue in &registry.queues {
                queue.withdraw(id, result);
            }
            registry.pending.remove(at)
        };
        self.tell_rooms(settled.copies());
    }

    /// `delegatedApprovalsFor`: the pending delegated approvals (and hand-off copies) a top-level
    /// session should show.
    pub fn delegated_approvals_for(&self, session_id: &str) -> Vec<Delegated> {
        self.lock().waiting_for(session_id).cloned().collect()
    }

    /// What answers the request `id` in one of the chats `shows` takes; `None` when it does not wait there.
    pub fn answer_of(&self, id: &str, shows: impl Fn(&str) -> bool) -> Option<Answer> {
        let registry = self.lock();
        let held = registry.pending.iter().find(|held| held.asked.id == id)?;
        held.copies().iter().find(|copy| shows(&copy.session_id)).map(|copy| copy.answer.clone())
    }

    /// `copies` came or went: the room of each chat that is a room's member shows what waits for its members.
    fn tell_rooms(&self, copies: &[Delegated]) {
        let Some(rooms) = self.rooms.get().and_then(Weak::upgrade) else { return };
        for member in copies.iter().filter_map(|copy| room_member_of_session(&copy.session_id)) {
            rooms.questions_moved(&member.room_id);
        }
    }
}

impl Registry {
    /// `liveQueuesOf`: queues of `session_id` still alive; disposed ones are dropped on the way.
    fn live_queues_of(&mut self, session_id: &str) -> Vec<Arc<dyn ApprovalQueue>> {
        self.queues.retain(|queue| !queue.disposed());
        self.queues.iter().filter(|queue| queue.session_id() == session_id).cloned().collect()
    }

    fn waiting_for<'a>(&'a self, session_id: &'a str) -> impl Iterator<Item = &'a Delegated> {
        self.pending.iter().flat_map(Pending::copies).filter(move |copy| copy.session_id == session_id)
    }

    /// `offerTo`: `copy` in its chat's live queues.
    fn offer(&mut self, copy: &Delegated) {
        for queue in self.live_queues_of(&copy.session_id) {
            queue.offer(copy);
        }
    }

    /// `syncHandoffCopies`: bring each pending request of `session_id` that hand-offs reach to exactly
    /// the chats now handing it work: a new chat gets its copy, a chat whose hand-offs all ended loses
    /// only its own. The copies that came or went.
    fn sync_copies(&mut self, session_id: &str) -> Vec<Delegated> {
        let chats = chats_of(self, session_id);
        let (mut gone, mut new) = (Vec::new(), Vec::new());
        for held in &mut self.pending {
            let Some((copy_for, copies)) = &mut held.handoff else { continue };
            if held.asked.session_id != session_id {
                continue;
            }
            gone.extend(copies.extract_if(.., |copy| !chats.iter().any(|(chat, _)| *chat == copy.session_id)));
            for (chat, title) in &chats {
                if copies.iter().any(|copy| copy.session_id == *chat) {
                    continue;
                }
                let copy = Delegated { id: held.asked.id.clone(), session_id: chat.clone(), request: copy_for(chat, title), answer: held.asked.answer.clone() };
                copies.push(copy.clone());
                new.push(copy);
            }
        }
        for copy in &gone {
            for queue in self.live_queues_of(&copy.session_id) {
                queue.withdraw(&copy.id, None);
            }
        }
        for copy in &new {
            self.offer(copy);
        }
        gone.append(&mut new);
        gone
    }
}

/// The handle `register_queue` returns.
pub struct QueueHandle {
    queue: Arc<dyn ApprovalQueue>,
}

fn chats_of(registry: &Registry, session_id: &str) -> Vec<(String, String)> {
    let mut chats: Vec<(String, String)> = Vec::new();
    for handoff in registry.handoffs.iter().filter(|handoff| handoff.session_id == session_id) {
        chats.retain(|(chat, _)| *chat != handoff.surface_session_id);
        chats.push((handoff.surface_session_id.clone(), handoff.title.clone()));
    }
    chats
}

/// `pending.set(id, …)`: a known id keeps its place.
fn put_pending(registry: &mut Registry, entry: Pending) {
    match registry.pending.iter().position(|held| held.asked.id == entry.asked.id) {
        Some(at) => registry.pending[at] = entry,
        None => registry.pending.push(entry),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn watch(run: &str, task: &str, home: &str) -> Value {
        json!({ "runId": run, "taskSessionId": task, "homeSessionId": home })
    }

    #[tokio::test]
    async fn an_ended_hand_off_is_forgotten_with_the_task_session_whichever_order_its_end_and_note_come_in() {
        let host = DelegatedApprovalHost::new();
        let handoffs = HostHandoffs::new(host.clone());
        // Ended after it was noted.
        let (a, b) = (watch("run-a", "task-1", "chat-a"), watch("run-b", "task-2", "chat-b"));
        host.note_handoff(&a);
        host.note_handoff(&b);
        handoffs.end_watch(&a);
        handoffs.end_watch(&b);
        // Ended before it was ever noted.
        let early = watch("run-c", "task-3", "chat-c");
        handoffs.end_watch(&early);
        assert_eq!(host.ended_held(), 3);

        host.session_ended("task-1");
        host.session_ended("task-3");
        assert_eq!(host.ended_held(), 1);

        host.note_handoff(&b);
        assert!(host.handoff_chats_of("task-2").is_empty(), "an ended hand-off of a session that is still there is not noted again");

        // A note that follows an end that named no task learns it.
        host.end_handoff("run-d");
        host.note_handoff(&watch("run-d", "task-4", "chat-d"));
        host.session_ended("task-4");
        assert_eq!(host.ended_held(), 1);
    }
}

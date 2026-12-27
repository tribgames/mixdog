//! What the agent pool lists: the rows a user sees for working, finished and cancelled agents, their usage
//! counters and the progress of a turn in flight.

use std::sync::Mutex;

use super::*;

const NOW: f64 = 10_000_000.0;

#[derive(Default)]
struct Rig {
    workers: Vec<Value>,
    headers: HashMap<String, Row>,
    running: HashSet<String>,
    awaiting: HashSet<String>,
    entries: HashMap<String, RuntimeEntry>,
    routes: Mutex<HashMap<String, Arc<Row>>>,
    /// The settle identities the store fixed: session to `(turns, identity)`, shared by the rigs of one store.
    settled: Arc<Mutex<HashMap<String, (u64, Value)>>>,
    delivered: HashSet<String>,
    undeliverable: HashSet<String>,
    leads: Vec<Value>,
    /// The ids whose headers were asked for, in order.
    asked: Mutex<Vec<String>>,
    /// The sessions a turn starts on while the headers are read.
    starting: HashSet<String>,
    started: Mutex<HashSet<String>>,
}

#[async_trait]
impl PoolStore for Rig {
    async fn agent_index(&self) -> Option<Value> {
        Some(json!({ "workers": self.workers }))
    }
    async fn lead_index(&self) -> Option<Value> {
        Some(json!({ "workers": self.leads }))
    }
    async fn headers(&self, ids: &[String]) -> Vec<Option<Row>> {
        self.asked.lock().unwrap().extend_from_slice(ids);
        self.started.lock().unwrap().extend(self.starting.iter().cloned());
        ids.iter().map(|id| self.headers.get(id).cloned()).collect()
    }
    async fn settle_identities(&self, fixes: &[SettleFix]) -> Vec<Value> {
        let mut settled = self.settled.lock().unwrap();
        fixes
            .iter()
            .map(|fix| match settled.get(&fix.session_id) {
                Some((turns, identity)) if *turns == fix.turns => identity.clone(),
                _ => {
                    settled.insert(fix.session_id.clone(), (fix.turns, fix.candidate.clone()));
                    fix.candidate.clone()
                }
            })
            .collect()
    }
}

impl PoolLive for Rig {
    fn now(&self) -> f64 {
        NOW
    }
    fn running(&self) -> HashSet<String> {
        self.running.union(&self.started.lock().unwrap()).cloned().collect()
    }
    fn awaiting_shell(&self) -> HashSet<String> {
        self.awaiting.clone()
    }
    fn live_session(&self, _: &str) -> Option<Arc<Row>> {
        None
    }
    fn request_route(&self, id: &str) -> Option<Arc<Row>> {
        self.routes.lock().unwrap().get(id).cloned()
    }
    fn runtime_entry(&self, id: &str) -> Option<RuntimeEntry> {
        self.entries.get(id).cloned()
    }
    fn ledger_tokens(&self, _: &[(String, Vec<String>)]) -> HashMap<String, String> {
        HashMap::new()
    }
    fn stall_warn_ms(&self, _: Option<&str>) -> f64 {
        90_000.0
    }
    fn delivered(&self, id: &str, _: Option<&str>) -> bool {
        self.delivered.contains(id)
    }
    fn undeliverable(&self, id: &str, _: Option<&str>) -> bool {
        self.undeliverable.contains(id)
    }
}

fn object(value: Value) -> Row {
    value.as_object().unwrap().clone()
}

async fn list(rig: Rig) -> Vec<Value> {
    let rig = Arc::new(rig);
    AgentPool::new(rig.clone(), rig).list().await.unwrap()
}

fn worker(id: &str, tag: &str, status: &str) -> Value {
    json!({ "sessionId": id, "tag": tag, "agent": "worker", "status": status, "startedAt": 1_000_000, "ownerSessionId": "owner" })
}

fn number(value: &Value) -> f64 {
    value.as_f64().unwrap()
}

#[test]
fn usage_counters_sum_what_the_session_recorded_and_ignore_what_it_never_did() {
    assert_eq!(usage_totals(None), (None, None));
    let (usage, calls) = usage_totals(Some(&object(json!({ "totalInputTokens": 10, "totalOutputTokens": 5, "totalToolCalls": 3 }))));
    let usage = usage.unwrap();
    assert_eq!((number(&usage["inputTokens"]), number(&usage["outputTokens"]), number(&usage["totalTokens"])), (10.0, 5.0, 15.0));
    assert_eq!(number(&calls.unwrap()), 3.0);
    // One recorded counter is enough; the other counts as zero.
    let (usage, calls) = usage_totals(Some(&object(json!({ "totalOutputTokens": 7 }))));
    assert_eq!(number(&usage.unwrap()["totalTokens"]), 7.0);
    assert_eq!(calls, None);
    // A counter that is negative or no number was never recorded.
    assert_eq!(usage_totals(Some(&object(json!({ "totalInputTokens": -1, "totalOutputTokens": "9", "totalToolCalls": -2 })))), (None, None));
}

#[tokio::test]
async fn a_stored_row_carries_the_usage_counters_of_its_session_header() {
    let mut rig = Rig::default();
    rig.workers = vec![worker("s1", "a1", "completed"), worker("s2", "a2", "completed")];
    for row in &mut rig.workers {
        row["finishedAt"] = json!(NOW - 1000.0);
    }
    rig.headers.insert("s1".into(), object(json!({ "totalInputTokens": 100, "totalOutputTokens": 20, "totalToolCalls": 4 })));
    let rows = list(rig).await;
    assert_eq!(rows.len(), 2);
    assert_eq!(number(&rows[0]["usage"]["totalTokens"]), 120.0);
    assert_eq!(number(&rows[0]["toolCalls"]), 4.0);
    assert_eq!((&rows[1]["usage"], &rows[1]["toolCalls"]), (&Value::Null, &Value::Null));
}

#[tokio::test]
async fn a_working_agent_shows_running_and_a_finished_one_stays_listed_for_an_hour_only() {
    let mut rig = Rig::default();
    let mut recent = worker("done_recent", "a1", "completed");
    recent["finishedAt"] = json!(NOW - 60_000.0);
    let mut old = worker("done_old", "a2", "completed");
    old["finishedAt"] = json!(NOW - AGENT_PANE_VISIBLE_MS - 1.0);
    rig.workers = vec![worker("busy", "a3", "running"), recent, old];
    rig.running.insert("busy".into());
    let rows = list(rig).await;
    let shown: Vec<(&str, &str)> = rows.iter().map(|row| (row["tag"].as_str().unwrap(), row["status"].as_str().unwrap())).collect();
    assert_eq!(shown, [("a1", "completed"), ("a3", "running")]);
}

//! The tests of `statusline-segments.test.mjs`, over a map of files instead of a temporary data directory: the scan, the
//! caches and the liveness rules are the module's; the files, the pids, the clock and the background are fed in.

use std::collections::BTreeMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;

use mixdog_view_model::display::statusline_segments::BackgroundRun;
use mixdog_view_model::display::statusline_segments::Clock;
use mixdog_view_model::display::statusline_segments::SegmentSource;
use mixdog_view_model::display::statusline_segments::StatuslineSegments;
use mixdog_view_model::display::statusline_segments::unconfirmed_shell_count;
use serde_json::Value;
use serde_json::json;

const START: f64 = 1_700_000_000_000.0;
/// The pid of "this process" in these tests.
const ME: u64 = 4242;
/// A pid no process has.
const GONE: u64 = 2_147_483_646;

#[derive(Default)]
struct World {
    files: Mutex<BTreeMap<String, (String, f64)>>,
    memory: Mutex<Option<String>>,
    alive: Mutex<HashSet<u64>>,
    now: Mutex<f64>,
}

impl World {
    fn new() -> Arc<Self> {
        let world = Arc::new(Self::default());
        *world.now.lock().unwrap() = START;
        world.alive.lock().unwrap().insert(ME);
        world
    }

    fn now(&self) -> f64 {
        *self.now.lock().unwrap()
    }

    fn put(&self, name: &str, text: &str) {
        let at = self.now();
        self.files.lock().unwrap().insert(name.to_owned(), (text.to_owned(), at));
    }

    fn record(&self, id: &str, record: Value) {
        self.put(&format!("{id}.json"), &record.to_string());
    }

    fn marker(&self, id: &str, owner: u64) {
        self.put(&format!("{id}.owner-{owner}"), "");
    }

    fn remove(&self, name: &str) {
        self.files.lock().unwrap().remove(name);
    }

    fn segments(self: &Arc<Self>) -> Arc<StatuslineSegments> {
        let world = Arc::clone(self);
        let clock: Clock = Arc::new(move || world.now());
        StatuslineSegments::new(Arc::clone(self) as Arc<dyn SegmentSource>, Arc::new(Inline), clock)
    }
}

impl SegmentSource for World {
    fn shell_job_names(&self) -> Option<Vec<String>> {
        let files = self.files.lock().unwrap();
        (!files.is_empty()).then(|| files.keys().cloned().collect())
    }

    fn shell_job_text(&self, name: &str) -> Option<String> {
        self.files.lock().unwrap().get(name).map(|(text, _)| text.clone())
    }

    fn shell_job_mtime_ms(&self, name: &str) -> Option<f64> {
        self.files.lock().unwrap().get(name).map(|(_, at)| *at)
    }

    fn shell_job_file_exists(&self, name: &str) -> bool {
        self.files.lock().unwrap().contains_key(name)
    }

    fn memory_cycle_state_text(&self) -> Option<String> {
        self.memory.lock().unwrap().clone()
    }

    fn pid_alive(&self, pid: u64) -> bool {
        self.alive.lock().unwrap().contains(&pid)
    }
}

/// Runs the refresh where it is handed over: the next render call sees it.
struct Inline;

impl BackgroundRun for Inline {
    fn run(&self, job: Box<dyn FnOnce() + Send>) {
        job();
    }
}

fn task_ids(jobs: &Value) -> HashSet<String> {
    jobs.as_array().expect("jobs").iter().map(|job| job["taskId"].as_str().unwrap_or_default().to_owned()).collect()
}

#[test]
fn a_session_keeps_its_shell_jobs_while_the_polling_owner_pid_alternates() {
    let world = World::new();
    let segments = world.segments();
    let id = format!("job_{}_owners", START);
    world.record(&id, json!({ "pid": ME, "command": "npm run dev", "ownerSessionId": "sess-a", "startedAt": START }));
    world.marker(&id, ME);
    let (owner_a, owner_b) = (ME as f64, (ME + 100_000) as f64);
    let session_count = |owner: f64| segments.shell_jobs_status(owner, Some("sess-a"))["count"].clone();
    // Warm both owners' caches.
    for _ in 0..2 {
        session_count(owner_a);
        session_count(owner_b);
    }
    for poll in 0..6 {
        assert_eq!(session_count(if poll % 2 == 1 { owner_b } else { owner_a }), json!(1), "poll {poll}");
    }
    // The owner-wide aggregate stays pid-scoped.
    assert_eq!(segments.shell_jobs_status(owner_a, None)["count"], json!(1));
    assert_eq!(segments.shell_jobs_status(owner_b, None)["count"], json!(0));
}

#[test]
fn a_foreground_command_whose_termination_is_unconfirmed_stays_listed_after_its_root_exits() {
    let world = World::new();
    let segments = world.segments();
    let id = format!("job_{}_unconfirmed", START);
    // The root pid is gone; a descendant may still be alive. The owner lives.
    world.record(
        &id,
        json!({ "pid": GONE, "ownerSessionId": "sess-unconfirmed", "command": "node server.js", "foreground": true, "terminationUnconfirmed": true }),
    );
    world.marker(&id, ME);
    let status = segments.shell_jobs_status_fresh(ME as f64);
    assert_eq!(status["count"], json!(1));
    let jobs = status["sessions"]["sess-unconfirmed"]["jobs"].as_array().expect("jobs");
    assert_eq!(
        jobs.iter().map(|job| (job["command"].clone(), job["terminationUnconfirmed"].clone())).collect::<Vec<_>>(),
        [(json!("node server.js"), json!(true))]
    );
    assert_eq!(unconfirmed_shell_count(&status), 1);
}

#[test]
fn a_closed_sessions_unconfirmed_shells_stay_listed_until_their_records_retire_or_complete() {
    let world = World::new();
    let segments = world.segments();
    let write = |id: &str, record: Value, owner: u64| {
        let mut base =
            json!({ "ownerSessionId": "sess-closed", "foreground": true, "terminationUnconfirmed": true, "ownerSessionClosed": true, "cwd": "/work" });
        base.as_object_mut().unwrap().extend(record.as_object().unwrap().clone());
        world.record(id, base);
        world.marker(id, owner);
    };
    let orphan = format!("job_{}_orphan", START);
    let survivor = format!("job_{}_survivor", START);
    let dead_owner = format!("job_{}_dead-owner", START);
    // Missing or empty survivor lists cannot confirm a failed observation. The owner host still owns the hold after its
    // session has closed.
    write(&orphan, json!({ "pid": GONE, "command": "npm test" }), ME);
    write(&survivor, json!({ "pid": GONE - 1, "survivorPids": [ME], "command": "node server.js" }), ME);
    write(&dead_owner, json!({ "pid": ME, "command": "stale hold" }), GONE - 2);
    let held: HashSet<String> = [orphan.clone(), survivor.clone()].into_iter().collect();
    let mut status = segments.shell_jobs_status_fresh(ME as f64);
    assert_eq!(status["count"], json!(2));
    assert_eq!(task_ids(&status["orphaned"]), held, "both unresolved holds are offered to other sessions, but a dead host owns no hold");
    assert_eq!(task_ids(&status["sessions"]["sess-closed"]["jobs"]), held);
    assert!(status["orphaned"].as_array().unwrap().iter().all(|job| job["terminationUnconfirmed"] == json!(true)));

    write(&orphan, json!({ "pid": GONE, "survivorPids": [], "command": "npm test" }), ME);
    status = segments.shell_jobs_status_fresh(ME as f64);
    assert_eq!(task_ids(&status["orphaned"]), held, "an empty observation does not retire the hold");

    // Explicitly releasing a foreground hold retires its record.
    world.remove(&format!("{orphan}.json"));
    world.remove(&format!("{orphan}.owner-{ME}"));
    status = segments.shell_jobs_status_fresh(ME as f64);
    assert_eq!(status["count"], json!(1));
    assert_eq!(task_ids(&status["orphaned"]), [survivor.clone()].into_iter().collect());

    // Completion is authoritative even if the last record still names a pid.
    world.put(&format!("{survivor}.done"), "");
    status = segments.shell_jobs_status_fresh(ME as f64);
    assert_eq!(status["count"], json!(0));
    assert_eq!(status["jobs"], json!([]));
    assert!(status.get("orphaned").is_none());
    assert!(status["sessions"].get("sess-closed").is_none());
}

#[test]
fn an_unreadable_directory_and_a_record_that_is_not_json_list_nothing() {
    let world = World::new();
    let segments = world.segments();
    assert_eq!(segments.shell_jobs_status_fresh(ME as f64), json!({ "count": 0, "elapsedLabel": "", "jobs": [], "sessions": {} }));
    world.put("job_1_x.json", "{ not json");
    world.put("job_1_x.owner-4242", "");
    assert_eq!(segments.shell_jobs_status_fresh(ME as f64)["count"], json!(0));
    assert_eq!(segments.shell_jobs_status(f64::NAN, Some("s")), json!({ "count": 0, "elapsedLabel": "", "jobs": [], "finished": [] }));
    assert_eq!(segments.shell_jobs_status(ME as f64, Some("  ")), json!({ "count": 0, "elapsedLabel": "", "jobs": [], "finished": [] }));
}

//! What the shared statistics learn while the app works: whether they can be joined at all ([`offer`]), which built-in
//! extensions and connectors were used, noted only while the person takes part ([`listen`]), and how long the running tasks
//! have been at work ([`task`]).

use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

static OFFERED: AtomicBool = AtomicBool::new(false);
static LISTENING: AtomicBool = AtomicBool::new(false);
static SEEN: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
static TASKS: Mutex<Vec<Task>> = Mutex::new(Vec::new());
static ENDED: Mutex<Vec<Ended>> = Mutex::new(Vec::new());
static STARTED: tokio::sync::Notify = tokio::sync::Notify::const_new();
static ENDS: AtomicU64 = AtomicU64::new(0);

/// A turn under way, in ms of [`awake_ms`].
struct Task {
    turn: String,
    /// The turn whose work it goes on with.
    of: Option<String>,
    /// The change record of the turn is kept under it.
    checkpoint: String,
    started: u64,
    /// The waits on the person that are over, and when the open one began.
    waited: u64,
    waiting: Option<u64>,
}

/// A turn, as its requests are counted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Running {
    /// The turn its task began with.
    pub turn: String,
    /// Its own name, where the app went on in it with the task of another; else empty.
    pub part: String,
    pub checkpoint: String,
    /// How long it has been at work, without its waits on the person and without the time this PC slept.
    pub ms: u64,
}

/// A turn that came to its end by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ended {
    /// [`Running::turn`]
    pub turn: String,
    /// [`Running::part`]
    pub part: String,
    /// Epoch ms.
    pub at: i64,
    /// [`Running::ms`]
    pub ms: u64,
    /// A tool ran in it.
    pub tools: bool,
}

/// The built-in tools that belong to an extension.
const TOOLS: [(&str, &str); 10] = [
    ("worktree", "git"),
    ("memory", "memory"),
    ("recall", "memory"),
    ("browser", "browser"),
    ("browser_devtools", "browser"),
    ("computer", "computer"),
    ("office", "office"),
    ("media", "media"),
    ("tidy", "tidy"),
    ("visualize", "visualize"),
];

/// The statistics can be joined in this process; without this no send is even described for them.
pub fn offer() {
    OFFERED.store(true, Ordering::Relaxed);
}

pub fn offered() -> bool {
    OFFERED.load(Ordering::Relaxed)
}

/// Whether uses are noted from here on; what was noted goes when they are not.
pub fn listen(on: bool) {
    if LISTENING.swap(on, Ordering::Relaxed) && !on {
        take();
        take_ended();
    }
}

/// The extension or connector `id` of the built-in catalogue was used.
pub fn note(id: &'static str) {
    if !LISTENING.load(Ordering::Relaxed) {
        return;
    }
    let mut seen = SEEN.lock().unwrap_or_else(PoisonError::into_inner);
    if !seen.contains(&id) {
        seen.push(id);
    }
}

/// The extension the built-in tool `name` belongs to.
pub fn extension_of(name: &str) -> Option<&'static str> {
    TOOLS.iter().find(|(tool, _)| *tool == name).map(|(_, extension)| *extension)
}

/// The tool `name` runs.
pub(crate) fn note_tool(name: &str) {
    if LISTENING.load(Ordering::Relaxed)
        && let Some(extension) = extension_of(name)
    {
        note(extension);
    }
}

/// What was used since the last call.
pub fn take() -> Vec<&'static str> {
    std::mem::take(&mut SEEN.lock().unwrap_or_else(PoisonError::into_inner))
}

/// The tasks that ended since the last call.
pub fn take_ended() -> Vec<Ended> {
    std::mem::take(&mut ENDED.lock().unwrap_or_else(PoisonError::into_inner))
}

/// The time this PC was awake, from some start.
fn awake_ms() -> u64 {
    #[cfg(windows)]
    {
        let mut hundred_ns = 0;
        // SAFETY: the call writes one number to a live local.
        unsafe { windows_sys::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTime(&raw mut hundred_ns) };
        hundred_ns / 10_000
    }
    // The clock behind `Instant` stands still in sleep on Linux and macOS, and only there.
    #[cfg(not(windows))]
    {
        static START: std::sync::LazyLock<std::time::Instant> = std::sync::LazyLock::new(std::time::Instant::now);
        u64::try_from(START.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

fn with_task<T>(turn: &str, change: impl FnOnce(&mut Task) -> T) -> Option<T> {
    if !offered() {
        return None;
    }
    TASKS.lock().unwrap_or_else(PoisonError::into_inner).iter_mut().find(|task| task.turn == turn).map(change)
}

/// A turn starts; `of` is the one whose work the app goes on with in it, where nobody asked for anything new.
pub fn task_started(turn: &str, of: Option<String>, checkpoint: &str) {
    if offered() {
        let task = Task { turn: turn.to_owned(), of, checkpoint: checkpoint.to_owned(), started: awake_ms(), waited: 0, waiting: None };
        TASKS.lock().unwrap_or_else(PoisonError::into_inner).push(task);
        STARTED.notify_waiters();
    }
}

/// Resolves when a task starts after this call.
pub fn next_start() -> impl Future<Output = ()> {
    STARTED.notified()
}

/// How many tasks ended in this process, however they did.
pub fn ends() -> u64 {
    ENDS.load(Ordering::Relaxed)
}

/// Whether the task of `turn` waits on the person from here on.
pub fn task_waits(turn: &str, waits: bool) {
    with_task(turn, |task| {
        let now = awake_ms();
        if waits {
            task.waiting.get_or_insert(now);
        } else {
            task.waited += task.waiting.take().map_or(0, |since| now - since);
        }
    });
}

/// The task of `turn` is over at `at` (epoch ms); `by_itself`, not stopped or failed; `tools` ran in it.
pub fn task_ended(turn: &str, at: i64, by_itself: bool, tools: bool) {
    if offered() {
        if by_itself
            && LISTENING.load(Ordering::Relaxed)
            && let Some(Running { turn, part, ms, .. }) = task(turn)
        {
            ENDED.lock().unwrap_or_else(PoisonError::into_inner).push(Ended { turn, part, at, ms, tools });
        }
        TASKS.lock().unwrap_or_else(PoisonError::into_inner).retain(|task| task.turn != turn);
        ENDS.fetch_add(1, Ordering::Relaxed);
    }
}

/// What is known of `turn` while it is under way.
pub fn task(turn: &str) -> Option<Running> {
    with_task(turn, |task| {
        let now = awake_ms();
        let ms = now - task.started - task.waited - task.waiting.map_or(0, |since| now - since);
        let (of, part) = task.of.clone().map_or_else(|| (turn.to_owned(), String::new()), |of| (of, turn.to_owned()));
        Running { turn: of, part, checkpoint: task.checkpoint.clone(), ms }
    })
}

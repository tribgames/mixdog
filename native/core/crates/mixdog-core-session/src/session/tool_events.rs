use std::collections::VecDeque;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;

use mixdog_rt::CancellationToken;
use mixdog_rt::InLane;
use mixdog_rt::LaneToken;
use mixdog_rt::MaintenanceIo;
use mixdog_rt::TaskClass;
use mixdog_statefile::Opts;
use mixdog_store::schema::record::Header;
use serde_json::Value;

use super::Clock;

/// `PLUGIN_LOG_MAX_BYTES` and `PLUGIN_LOG_KEEP_BYTES` (`mixdog-debug.cjs`).
const MAX_BYTES: u64 = 10 * 1024 * 1024;
const KEEP_BYTES: u64 = 2 * 1024 * 1024;
/// A wedged disk must not turn the queue into a memory leak.
const MAX_QUEUED_LINES: usize = 4096;
/// Other processes append to the same file; re-measure now and then.
const RESTAT_EVERY_DRAINS: u64 = 256;

#[derive(Default)]
struct Queue {
    lines: VecDeque<String>,
    /// The file's last known size.
    bytes: Option<u64>,
    drains: u64,
    running: bool,
    /// Woken when a drain ends with nothing left to write.
    #[cfg(any(test, feature = "test-support"))]
    drained: Arc<tokio::sync::Notify>,
}

pub struct ToolEventsLog {
    path: PathBuf,
    io: MaintenanceIo,
    clock: Arc<dyn Clock>,
    queue: Arc<Mutex<Queue>>,
}

fn lock(queue: &Mutex<Queue>) -> MutexGuard<'_, Queue> {
    queue.lock().unwrap_or_else(|e| e.into_inner())
}

fn measure(lane: &InLane<MaintenanceIo>, path: &Path) -> u64 {
    mixdog_statefile::metadata(lane, path).map_or(0, |meta| meta.len())
}

/// Cuts the file to its last `KEEP_BYTES`, from a line boundary; returns the size left.
fn rotate(lane: &InLane<MaintenanceIo>, path: &Path) -> std::io::Result<u64> {
    let buffer = mixdog_statefile::read_content(path)?.unwrap_or_default();
    if buffer.len() as u64 <= MAX_BYTES {
        return Ok(buffer.len() as u64);
    }
    let mut tail = &buffer[buffer.len() - KEEP_BYTES as usize..];
    if let Some(newline) = tail.iter().position(|&b| b == b'\n')
        && newline + 1 < tail.len()
    {
        tail = &tail[newline + 1..];
    }
    mixdog_statefile::write_file(lane, path, tail, &Opts::default()).map_err(|error| std::io::Error::other(error.to_string()))?;
    Ok(tail.len() as u64)
}

/// One batch (`drain`'s loop body): the new known size, or the failure.
fn write_batch(lane: &InLane<MaintenanceIo>, path: &Path, known: Option<u64>, restat: bool, chunk: &str) -> std::io::Result<u64> {
    let mut bytes = match known {
        Some(bytes) if !restat => bytes,
        _ => measure(lane, path),
    };
    let size = chunk.len() as u64;
    if bytes + size > MAX_BYTES {
        bytes = measure(lane, path);
        if bytes + size > MAX_BYTES {
            bytes = rotate(lane, path)?;
        }
    }
    mixdog_statefile::append_file(lane, path, chunk.as_bytes())?;
    Ok(bytes + size)
}

impl ToolEventsLog {
    pub fn new(data_dir: &Path, io: MaintenanceIo, clock: Arc<dyn Clock>) -> Self {
        Self { path: data_dir.join("tool-events.log"), io, clock, queue: Arc::new(Mutex::new(Queue::default())) }
    }

    /// `_logSessionCloseMetric(id, existing, closedAt, reason)`: the close of a session whose
    /// stored `header` is `existing`, landed at `closed_at_ms`. Called once the tombstone write
    /// was acknowledged: the line is stamped now, its `lifeMs` ends at the close.
    pub fn session_closed(&self, id: &str, header: &Header, reason: &str, closed_at_ms: i64) {
        let text = |key: &str| header.get(key).and_then(Value::as_str).filter(|value| !value.is_empty()).unwrap_or("-").to_owned();
        let created = header.get("createdAt").and_then(Value::as_f64).filter(|created| *created > 0.0);
        let life_ms = created.map_or(0.0, |created| closed_at_ms as f64 - created);
        let ts = mixdog_agent::agent_tool::stamp::iso_from_ms(self.clock.now_ms());
        self.append(format!(
            "[{ts}] [session-close] owner={} agent={} reason={reason} lifeMs={} id={id}\n",
            text("owner"),
            text("agent"),
            mixdog_js::number_to_string(life_ms),
        ));
    }

    fn append(&self, line: String) {
        let start = {
            let mut queue = lock(&self.queue);
            queue.lines.push_back(line);
            if queue.lines.len() > MAX_QUEUED_LINES {
                queue.lines.pop_front();
            }
            !std::mem::replace(&mut queue.running, true)
        };
        if start {
            let (path, io, queue) = (self.path.clone(), self.io, self.queue.clone());
            drop(mixdog_rt::spawn("tool-events-log", TaskClass::Work, drain(path, io, queue)));
        }
    }

    /// Resolves once everything queued so far has been written (or dropped).
    #[cfg(any(test, feature = "test-support"))]
    pub async fn flush(&self) {
        let drained = lock(&self.queue).drained.clone();
        super::testing::awaiting(|| "the tool-events queue to drain".to_owned(), async {
            loop {
                let idle = drained.notified();
                tokio::pin!(idle);
                idle.as_mut().enable();
                if !lock(&self.queue).running {
                    return;
                }
                idle.await;
            }
        })
        .await;
    }
}

async fn drain(path: PathBuf, io: MaintenanceIo, queue: Arc<Mutex<Queue>>) {
    let mut restat = {
        let mut state = lock(&queue);
        state.drains += 1;
        state.drains.is_multiple_of(RESTAT_EVERY_DRAINS)
    };
    loop {
        let (chunk, known) = {
            let mut state = lock(&queue);
            if state.lines.is_empty() {
                state.running = false;
                #[cfg(any(test, feature = "test-support"))]
                state.drained.notify_waiters();
                return;
            }
            (state.lines.drain(..).collect::<String>(), state.bytes)
        };
        let target = path.clone();
        let wrote = match io.submit(&CancellationToken::new(), move |lane| write_batch(lane, &target, known, restat, &chunk)) {
            Ok(job) => job.await.ok().and_then(Result::ok),
            Err(_) => None,
        };
        restat = false;
        let mut state = lock(&queue);
        state.bytes = wrote;
        if wrote.is_none() {
            state.lines.clear();
        }
    }
}

//! What the core holds in memory for a next use goes once none came for a while: the results of finished background tasks, the
//! texts behind the line views of sessions no longer loaded, and the bytes of images sent.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use futures::FutureExt;
use mixdog_agent::agent_tool::board::JobBoard;
use mixdog_core_base::maintenance::Clock;
use mixdog_core_base::maintenance::DEFAULT_TICK;
use mixdog_core_base::maintenance::MaintenanceSchedule;
use mixdog_core_base::maintenance::TaskOptions;
use mixdog_core_session::session::SessionDirectory;
use mixdog_tools::fs::ReadState;

const UNUSED: Duration = Duration::from_secs(30 * 60);

pub fn register(schedule: &Arc<MaintenanceSchedule>, boards: [JobBoard; 2], read_state: Arc<ReadState>, directory: Arc<SessionDirectory>, clock: &Clock) {
    let run = Arc::new(move || {
        for board in &boards {
            board.drop_expired();
        }
        let loaded = directory.loaded_ids();
        let loaded: HashSet<&str> = loaded.iter().map(|id| id.as_str()).collect();
        read_state.retire_unused_views(&|session| loaded.contains(session), UNUSED);
        mixdog_image_vault::vault::drop_unused_bytes(UNUSED);
        async { Ok(()) }.boxed()
    });
    let options = TaskOptions { interval: DEFAULT_TICK, initial_delay: DEFAULT_TICK, on_error: None, needs_idle: false };
    let _ = schedule.register_task("idle-memory", run, options, clock());
}

use std::time::Duration;

/// How long a test waits for something that must arrive before it calls it hung. A passing test never waits it out, so it
/// outlasts a machine that stalls for seconds, and stays under the runner's own end (`.config/nextest.toml`), which names no
/// wait. Not for a limit that is itself what a test checks.
pub const HANG_LIMIT: Duration = Duration::from_secs(30);

//! What the processes of a running command use, as the process layer reads it ([`super::SurvivorWatch::used`]). Two readings tell a
//! silent command that works from one that waits.

/// The share of one core, in percent, from which a command works: the timers and file watchers of an idle server stay below.
const WORK_CPU_PERCENT: u64 = 2;
/// The bytes a minute from which a command that hardly computes works (a copy, a download).
const WORK_BYTES_PER_MINUTE: u64 = 1024 * 1024;

/// What a command's processes used since it started, those that ended included.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct TreeUse {
    pub cpu_us: u64,
    pub io_bytes: u64,
}

impl TreeUse {
    /// Whether the use since `before`, of which `span_ms` passed, is work and not an idle program's background noise.
    pub fn worked_since(self, before: Self, span_ms: u64) -> bool {
        let cpu_us = self.cpu_us.saturating_sub(before.cpu_us);
        let io_bytes = self.io_bytes.saturating_sub(before.io_bytes);
        span_ms > 0 && (cpu_us >= span_ms * 10 * WORK_CPU_PERCENT || io_bytes >= (span_ms * WORK_BYTES_PER_MINUTE).div_ceil(60_000))
    }
}

//! What a running command's processes use: CPU time and bytes read and written, by the system's own accounting. On Windows the
//! command's job object counts every process that was ever in it. Elsewhere the live processes of the command are read, and
//! [`Usage`] keeps what each of them used past its end.

/// What a command's processes used since it started, those that ended included; it never falls.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct TreeUse {
    pub cpu_us: u64,
    pub io_bytes: u64,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
use tracked::{Row, Usage};

#[cfg(any(target_os = "linux", target_os = "macos", test))]
mod tracked {
    use std::collections::HashMap;
    use std::collections::HashSet;

    use super::TreeUse;

    /// Whether the system adds the bytes of a child its parent waited for to the parent's.
    const PARENT_TAKES_IO: bool = cfg!(not(target_os = "macos"));

    /// One process of the table; `token` tells it from a later process with its pid.
    #[derive(Clone)]
    pub(crate) struct Row {
        pub(crate) pid: u32,
        pub(crate) ppid: u32,
        pub(crate) session: u32,
        pub(crate) token: String,
    }

    /// What one process used.
    #[derive(Clone, Copy, Default)]
    pub(crate) struct Spent {
        pub(crate) cpu_us: u64,
        /// The CPU time of the children it waited for.
        pub(crate) waited_us: u64,
        pub(crate) io_bytes: u64,
    }

    struct Seen {
        ppid: u32,
        spent: Spent,
        /// What its ended children used and it has not been seen to take over: counted already, so not again when it does.
        owed: (u64, u64),
    }

    /// What one command's processes used, over the looks at them.
    #[derive(Default)]
    pub(crate) struct Usage {
        seen: HashMap<(u32, String), Seen>,
        total: TreeUse,
    }

    /// `grown` without what of it is `owed`; what stays owed.
    fn less_owed(grown: u64, owed: u64) -> (u64, u64) {
        (grown.saturating_sub(owed), owed.saturating_sub(grown))
    }

    impl Usage {
        /// The command's processes among `rows`: the one it started as, its session, the descendants that left it, and any seen
        /// as one of them before.
        pub(crate) fn members<'a>(&self, root: u32, root_token: Option<&str>, rows: &'a [Row]) -> Vec<&'a Row> {
            let ours = |row: &Row| {
                (row.pid == root && root_token.is_none_or(|token| token == row.token))
                    || (row.pid != root && row.session == root)
                    || self.seen.contains_key(&(row.pid, row.token.clone()))
            };
            let (mut found, mut rest): (Vec<&Row>, Vec<&Row>) = rows.iter().partition(|row| ours(row));
            let mut pids: HashSet<u32> = found.iter().map(|row| row.pid).collect();
            loop {
                let (children, others): (Vec<&Row>, Vec<&Row>) = rest.into_iter().partition(|row| pids.contains(&row.ppid));
                if children.is_empty() {
                    return found;
                }
                pids.extend(children.iter().map(|row| row.pid));
                found.extend(children);
                rest = others;
            }
        }

        /// Takes one look at the command's processes, `live`: what the command used up to it.
        pub(crate) fn add(&mut self, live: Vec<(Row, Spent)>) -> TreeUse {
            let mut before = std::mem::take(&mut self.seen);
            let known: Vec<Option<Seen>> = live.iter().map(|(row, _)| before.remove(&(row.pid, row.token.clone()))).collect();
            // What is left of `before` ended: its use moves to the nearest process above it that waited for it.
            let pids: HashSet<u32> = live.iter().map(|(row, _)| row.pid).collect();
            let parents: HashMap<u32, u32> = before.iter().map(|((pid, _), seen)| (*pid, seen.ppid)).collect();
            let mut ended: HashMap<u32, (u64, u64)> = HashMap::new();
            for seen in before.values() {
                let mut above = seen.ppid;
                for _ in 0..parents.len() {
                    match parents.get(&above) {
                        Some(next) if !pids.contains(&above) => above = *next,
                        _ => break,
                    }
                }
                let owed = ended.entry(above).or_default();
                owed.0 += seen.spent.cpu_us + seen.spent.waited_us;
                owed.1 += if PARENT_TAKES_IO { seen.spent.io_bytes } else { 0 };
            }
            for ((row, now), known) in live.into_iter().zip(known) {
                let (last, owed) = known.map_or_else(Default::default, |seen| (seen.spent, seen.owed));
                let more = ended.remove(&row.pid).unwrap_or_default();
                // A figure that could not be read this time reads as none.
                let spent =
                    Spent { cpu_us: now.cpu_us.max(last.cpu_us), waited_us: now.waited_us.max(last.waited_us), io_bytes: now.io_bytes.max(last.io_bytes) };
                let (waited, owed_cpu) = less_owed(spent.waited_us - last.waited_us, owed.0 + more.0);
                let (io, owed_io) = less_owed(spent.io_bytes - last.io_bytes, owed.1 + more.1);
                self.total.cpu_us += spent.cpu_us - last.cpu_us + waited;
                self.total.io_bytes += io;
                self.seen.insert((row.pid, row.token), Seen { ppid: row.ppid, spent, owed: (owed_cpu, owed_io) });
            }
            self.total
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn row(pid: u32, ppid: u32, session: u32) -> Row {
            Row { pid, ppid, session, token: format!("t{pid}") }
        }

        fn spent(cpu_us: u64, waited_us: u64, io_bytes: u64) -> Spent {
            Spent { cpu_us, waited_us, io_bytes }
        }

        #[test]
        fn a_command_is_its_session_and_the_descendants_that_left_it() {
            // 13 left the session, 14 is its child; 15's parent ended; 20 and 21 are someone else's.
            let rows = [row(14, 13, 13), row(13, 11, 13), row(10, 1, 10), row(11, 10, 10), row(15, 1, 10), row(20, 1, 20), row(21, 20, 20)];
            let pids = |usage: &Usage, token: Option<&str>, rows: &[Row]| {
                let mut pids: Vec<u32> = usage.members(10, token, rows).iter().map(|row| row.pid).collect();
                pids.sort_unstable();
                pids
            };
            let mut usage = Usage::default();
            assert_eq!(pids(&usage, Some("t10"), &rows), [10, 11, 13, 14, 15]);
            assert!(pids(&usage, None, &rows[5..]).is_empty());
            assert!(pids(&usage, Some("other"), &[row(10, 1, 10)]).is_empty(), "the pid is another process's now");
            usage.add(vec![(row(13, 11, 13), Spent::default())]);
            assert_eq!(pids(&usage, None, &[row(13, 1, 13)]), [13], "known although its parent ended");
        }

        /// A child that ends takes nothing back, whether its parent waited for it, waits for it later or never does, and what
        /// it used before is not counted again as its parent takes it over.
        #[test]
        fn an_ended_child_keeps_its_use_and_counts_once() {
            let mut usage = Usage::default();
            let first = usage.add(vec![(row(1, 0, 1), spent(5, 0, 10)), (row(2, 1, 1), spent(100, 0, 1_000)), (row(3, 2, 1), spent(40, 0, 500))]);
            assert_eq!(first, TreeUse { cpu_us: 145, io_bytes: 1_510 });
            // 2 and 3 ended, and nothing has waited for them yet.
            let gone = usage.add(vec![(row(1, 0, 1), spent(6, 0, 10))]);
            assert_eq!(gone, TreeUse { cpu_us: 146, io_bytes: 1_510 });
            // Their parent did now: 7 us and 20 bytes of it are from after the first look.
            let io = if PARENT_TAKES_IO { 10 + 1_520 } else { 10 + 20 };
            let waited = usage.add(vec![(row(1, 0, 1), spent(6, 147, io))]);
            assert_eq!(waited, TreeUse { cpu_us: 153, io_bytes: 1_530 });
            // An unreadable moment, and a new process at a known pid.
            let fresh = Row { token: "later".into(), ..row(2, 1, 1) };
            let after = usage.add(vec![(row(1, 0, 1), Spent::default()), (fresh, spent(3, 0, 4))]);
            assert_eq!(after, TreeUse { cpu_us: 156, io_bytes: 1_534 });
        }
    }
}

/// What the commands `roots` name used, each by the process it started as and what is known of it; `None` for one that cannot be
/// read. The process table is read once for all.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn used(roots: &[Option<&Followed>]) -> Vec<Option<TreeUse>> {
    let rows = rows();
    let look = |root: &Followed| {
        let mut usage = root.usage.lock().unwrap_or_else(|e| e.into_inner());
        let live: Vec<_> =
            usage.members(root.pid, root.token.as_deref(), rows.as_ref()?).into_iter().filter_map(|row| Some((row.clone(), sys::spent(row.pid)?))).collect();
        (!live.is_empty()).then(|| usage.add(live))
    };
    roots.iter().map(|root| root.and_then(look)).collect()
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
pub(crate) fn used(roots: &[Option<&Followed>]) -> Vec<Option<TreeUse>> {
    vec![None; roots.len()]
}

/// One command whose use is followed: the process it started as, and its use so far.
#[cfg(unix)]
pub(crate) struct Followed {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pid: u32,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    token: Option<String>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    usage: std::sync::Mutex<Usage>,
}

#[cfg(unix)]
impl Followed {
    #[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(unused_variables))]
    pub(crate) fn new(pid: u32, token: Option<String>) -> Self {
        Self {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            pid,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            token,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            usage: std::sync::Mutex::default(),
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn rows() -> Option<Vec<Row>> {
    use crate::tree::Reader;
    let table = crate::osproc::OsReader.table().ok()?;
    let row = |proc: &crate::tree::Proc| {
        // SAFETY: getsid has no memory preconditions; a refusal is -1, which no session has.
        let session = u32::try_from(unsafe { libc::getsid(proc.pid as libc::pid_t) }).unwrap_or(0);
        Row { pid: proc.pid, ppid: proc.ppid, session, token: proc.token.clone() }
    };
    Some(table.procs().iter().map(row).collect())
}

#[cfg(target_os = "linux")]
mod sys {
    use super::tracked::Spent;

    /// From `/proc/<pid>/stat` and `io`; `None` once the process is gone.
    pub(super) fn spent(pid: u32) -> Option<Spent> {
        let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
        // The command name may hold spaces and parentheses; the fields follow the last ')', from the third (state) on.
        let close = stat.iter().rposition(|&byte| byte == b')')?;
        let fields: Vec<&str> = std::str::from_utf8(stat.get(close + 2..)?).ok()?.split(' ').collect();
        // SAFETY: takes no pointers.
        let per_second = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) }).ok().filter(|ticks| *ticks > 0)?;
        let us = |number: usize| Some(fields.get(number - 3)?.parse::<u64>().ok()? * 1_000_000 / per_second);
        // The bytes that reached storage.
        let io = std::fs::read_to_string(format!("/proc/{pid}/io")).unwrap_or_default();
        let io_bytes =
            io.lines().filter_map(|line| line.strip_prefix("read_bytes: ").or_else(|| line.strip_prefix("write_bytes: "))?.parse::<u64>().ok()).sum();
        Some(Spent { cpu_us: us(14)? + us(15)?, waited_us: us(16)? + us(17)?, io_bytes })
    }
}

#[cfg(target_os = "macos")]
mod sys {
    use super::tracked::Spent;

    /// Nanoseconds a unit of the machine's clock, as a fraction.
    #[allow(deprecated, reason = "the one binding of it the workspace has")]
    fn clock_units() -> Option<(u32, u32)> {
        let mut clock = libc::mach_timebase_info { numer: 0, denom: 0 };
        // SAFETY: `clock` is the structure the call fills.
        let read = unsafe { libc::mach_timebase_info(&raw mut clock) };
        (read == 0 && clock.denom != 0).then_some((clock.numer, clock.denom))
    }

    /// From `proc_pid_rusage`; `None` once the process is gone.
    pub(super) fn spent(pid: u32) -> Option<Spent> {
        // SAFETY: a C struct of integers, for which all-zero bytes are a valid value.
        let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
        // SAFETY: `info` is the structure this flavor fills.
        let read = unsafe { libc::proc_pid_rusage(pid as libc::c_int, libc::RUSAGE_INFO_V2, (&raw mut info).cast()) };
        if read != 0 {
            return None;
        }
        let (numer, denom) = clock_units()?;
        let us = |units: u64| (u128::from(units) * u128::from(numer) / u128::from(denom) / 1_000) as u64;
        Some(Spent {
            cpu_us: us(info.ri_user_time + info.ri_system_time),
            waited_us: us(info.ri_child_user_time + info.ri_child_system_time),
            io_bytes: info.ri_diskio_bytesread + info.ri_diskio_byteswritten,
        })
    }
}

use std::time::Duration;

pub(super) struct CpuClock(Option<libc::clockid_t>);

pub(super) fn current() -> (Option<u64>, CpuClock) {
    // glibc 2.28 (the Linux release container) does not export `gettid(2)`.
    let id = unsafe { libc::syscall(libc::SYS_gettid) };
    let mut clock: libc::clockid_t = 0;
    let found = unsafe { libc::pthread_getcpuclockid(libc::pthread_self(), &mut clock) } == 0;
    (u64::try_from(id).ok(), CpuClock(found.then_some(clock)))
}

impl CpuClock {
    pub(super) fn read(&self) -> Option<Duration> {
        let clock = self.0?;
        let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        (unsafe { libc::clock_gettime(clock, &mut time) } == 0)
            .then(|| Duration::new(u64::try_from(time.tv_sec).unwrap_or(0), u32::try_from(time.tv_nsec).unwrap_or(0)))
    }
}

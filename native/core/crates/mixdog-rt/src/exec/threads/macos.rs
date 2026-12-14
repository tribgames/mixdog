use std::time::Duration;

pub(super) struct CpuClock(libc::mach_port_t);

pub(super) fn current() -> (Option<u64>, CpuClock) {
    let mut id = 0u64;
    let found = unsafe { libc::pthread_threadid_np(libc::pthread_self(), &mut id) } == 0;
    (found.then_some(id), CpuClock(unsafe { libc::pthread_mach_thread_np(libc::pthread_self()) }))
}

impl CpuClock {
    #[allow(deprecated, reason = "libc's mach thread_info binding is the one the workspace carries")]
    pub(super) fn read(&self) -> Option<Duration> {
        let mut info = std::mem::MaybeUninit::<libc::thread_basic_info>::zeroed();
        let mut count = libc::THREAD_BASIC_INFO_COUNT;
        let status = unsafe { libc::thread_info(self.0, libc::THREAD_BASIC_INFO as libc::thread_flavor_t, info.as_mut_ptr().cast(), &mut count) };
        if status != libc::KERN_SUCCESS {
            return None;
        }
        let info = unsafe { info.assume_init() };
        let time = |value: libc::time_value_t| {
            Duration::from_secs(u64::try_from(value.seconds).unwrap_or(0)) + Duration::from_micros(u64::try_from(value.microseconds).unwrap_or(0))
        };
        Some(time(info.user_time) + time(info.system_time))
    }
}

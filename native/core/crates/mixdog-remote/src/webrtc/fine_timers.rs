//! Timers that keep to the millisecond while a video is sent.
//!
//! Windows wakes a waiting thread by a clock that ticks every 15.6 ms unless a program asks for a finer one. A picture's slot opens
//! every 33 ms and the pacer sends every few: by the coarse clock both come up to a tick late, which costs a third of the pictures and
//! shows at the receiver as an uneven path.

/// Held for as long as one connection sends video.
pub(super) struct FineTimers(());

#[cfg(windows)]
#[link(name = "winmm")]
unsafe extern "system" {
    fn timeBeginPeriod(milliseconds: u32) -> u32;
    fn timeEndPeriod(milliseconds: u32) -> u32;
}

impl FineTimers {
    pub(super) fn begin() -> Self {
        #[cfg(windows)]
        // SAFETY: takes a number and touches no memory of ours; the system counts the requests of a process.
        unsafe {
            timeBeginPeriod(1);
        }
        Self(())
    }
}

impl Drop for FineTimers {
    fn drop(&mut self) {
        #[cfg(windows)]
        // SAFETY: as above; ends the one request this value stands for.
        unsafe {
            timeEndPeriod(1);
        }
    }
}

//! WebRTC for remote access, fully in Rust (SPEC §4.7): the MXT carrier data channels, the
//! live-view video with its input channel, the VP8 encoder and the frame sources.
//!
//! Connections run as tasks on RT-W; video encoding runs on the `webrtc-media` thread executor
//! (one thread per active track), so a slow peer or encoder never delays the core's control or
//! session work. The video codec is VP8 only.

pub mod capture;
pub mod carrier;
pub mod config;
pub mod convert;
pub mod encoder;
mod fine_timers;
pub mod host;
pub mod liveview;
mod load;
mod outbound;
mod peer;
pub mod relay;
pub mod screen;
pub mod signal;
pub mod sources;
pub mod track;
pub mod viewer;

#[cfg(test)]
mod bulk_bench;
#[cfg(test)]
mod interop;
#[cfg(test)]
mod pair_tests;
#[cfg(test)]
mod screen_host_tests;
#[cfg(test)]
mod send_queue_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod turn_tests;

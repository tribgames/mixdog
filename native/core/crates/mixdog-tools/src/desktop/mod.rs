//! Desktop-bridged tools: `browser`, `browser_devtools`, `visualize` over the host channel;
//! `computer` and `terminal` in-process.

pub mod browser;
pub mod browser_approval;
pub mod browser_bridge_run;
pub mod browser_engine;
mod browser_media;
#[cfg(test)]
mod browser_media_tests;
pub mod computer;
mod computer_abort;
mod computer_act;
mod computer_app_owned;
pub mod computer_authority;
pub mod computer_backend;
pub mod computer_bridge_run;
pub mod computer_budget;
mod computer_capture;
mod computer_command;
pub mod computer_delta;
pub mod computer_desktop_host;
mod computer_diagnose;
mod computer_env;
mod computer_feedback;
mod computer_frames;
mod computer_gnome;
pub mod computer_gnome_extension;
pub mod computer_history;
pub mod computer_image_output;
mod computer_internal_windows;
mod computer_io;
mod computer_keys;
pub mod computer_lane;
pub mod computer_launch_policy;
mod computer_lease;
pub mod computer_linux;
pub mod computer_marks_draw;
mod computer_ocr;
pub mod computer_pixels;
pub mod computer_pointer;
pub mod computer_policy;
pub mod computer_recovery;
mod computer_reply;
#[cfg_attr(not(windows), allow(dead_code, reason = "the screen stream is built for Windows alone"))]
mod computer_screen;
pub use computer_screen::pc_access_first_install;
#[cfg(windows)]
pub use computer_screen::pc_access_helper;
#[cfg(windows)]
pub use computer_screen::screen_source;
pub mod computer_screen_input;
mod computer_settle;
mod computer_targets;
pub mod computer_user_control;
mod computer_verify;
mod computer_zoom;
pub mod host;
pub mod mail_links;
pub mod pending;
pub mod reveal;
pub mod terminal;
pub mod visualize;

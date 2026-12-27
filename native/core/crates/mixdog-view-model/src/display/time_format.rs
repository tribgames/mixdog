//! `runtime/shared/time-format.mjs`: the compact elapsed-time labels every surface shares (`42s`, `9m 23s`, `1h 2m 3s`,
//! `1d 3h 20m`; one formatter, in `mixdog-tui-style`) and the local and UTC timestamp labels.

pub use mixdog_tui_style::time_format::DurationOptions;
pub use mixdog_tui_style::time_format::format_duration;
pub use mixdog_tui_style::time_format::format_elapsed;

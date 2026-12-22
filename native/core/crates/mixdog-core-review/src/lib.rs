// The core's stderr is a file: on a full disk `eprintln!` panics and ends the process.
#![deny(clippy::print_stderr)]
pub mod turn_review;

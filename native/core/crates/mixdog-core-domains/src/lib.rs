// The core's stderr is a file: on a full disk `eprintln!` panics and ends the process.
#![cfg_attr(not(test), deny(clippy::print_stderr))]

#[cfg(all(test, not(feature = "count-work")))]
compile_error!("mixdog-core-domains' tests need its test features: run them through cargo-gate, or add `--features mixdog-core-domains/count-work`");

mod attachments;
pub mod domains;
pub mod notify;
pub mod pricing;

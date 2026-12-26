//! JSON state files as `src/runtime/shared/atomic-file.mjs` keeps them, once for every crate:
//! atomic publication (temp file, fsync of the file and optionally the directory, rename with
//! Windows retries), a `.bak` of the replaced version, damaged-file recovery
//! (`<file>.corrupt-<ms>` plus `.bak` restore), the newer-version guard, and a per-file lock
//! with Node's timeout.
//!
//! Every function is blocking file I/O and takes the proof of the lane job it runs in
//! ([`mixdog_rt::InLane`]): reads on a read lane, writes and locks on a write lane. Waiting
//! for a held lock or a refused rename sleeps on that lane thread, never on an executor.
//! Callers that must not occupy a lane thread while waiting for another writer of the same
//! file order those writers themselves before submitting the job.

mod access;
mod json;
mod lock;
pub mod new_task_receipt;
mod publish;
mod trace;

#[cfg(test)]
mod state_file_tests;
#[cfg(test)]
mod tests;

pub use access::Access;
pub use access::create_dir;
pub use access::create_dir_all;
pub use access::create_new;
pub use access::create_private_dir_all;
pub use access::is_owner_only;
pub use access::secure_private_dir;
pub use access::sync_dir;
pub use access::unlaned;
#[cfg(windows)]
pub use access::verbatim_wide;
pub use json::FixedRecoveryClock;
pub use json::Invalid;
pub use json::JsonDamage;
pub use json::Peek;
pub use json::StateError;
pub use json::Validate;
pub use json::fix_recovery_clock;
pub use json::is_json_content;
pub use json::json_bytes;
pub use json::json_text_damage;
pub use json::json_text_problem;
pub use json::parse_json_text;
pub use json::peek;
pub use json::peek_recovered;
pub use json::quarantine_path;
pub use json::read_json;
pub use json::rename_with_retry;
pub use json::update_json;
pub use json::with_lock;
pub use json::write_file;
pub use json::write_file_stepped;
pub use json::write_file_with;
pub use json::write_json;
pub use lock::Attempt;
pub use lock::LockError;
pub use lock::LockHold;
pub use lock::LockOpts;
pub use lock::LockOwner;
pub use lock::default_timeout;
pub use lock::hold_lock;
pub use lock::hold_lock_one_deadline;
pub use lock::lock_path;
pub use lock::lock_retry_delay;
pub use lock::ms_duration;
pub use lock::process_exists;
pub use lock::steps as lock_steps;
pub use publish::Last;
pub use publish::OWNER_LOCK;
pub use publish::Opts;
pub use publish::PublishFailure;
pub use publish::Published;
pub use publish::Step;
pub use publish::append_file;
pub use publish::holds_no_data;
pub use publish::kind_root;
pub use publish::last_check;
pub use publish::link_below;
pub use publish::list_dir;
pub use publish::metadata;
pub use publish::mount_points;
pub use publish::own;
pub use publish::place_in;
pub use publish::read_content;
pub use publish::read_range;
pub use publish::remove_dir_all;
pub use publish::remove_file;
pub use publish::set_readonly;
pub use publish::symlink_metadata;

// The lanes that may read state files, and those that may write them and take their locks.
pub use mixdog_fsio::IoLane;
pub use mixdog_fsio::WriteLane;

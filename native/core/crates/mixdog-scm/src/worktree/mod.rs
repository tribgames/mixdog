//! Managed worktrees: typed refusals, names, settings, disk checks, includes, ownership, the
//! merge backend, the registry and the manager.

pub mod activity;
pub mod branches;
pub mod carry;
pub mod dependencies;
pub mod disk;
pub mod errors;
pub mod housekeeping;
pub mod idle;
pub(crate) mod in_base;
pub mod include;
pub mod isolated;
pub mod listing;
pub(crate) mod looked;
pub mod maintenance;
pub mod manager;
pub mod measure;
pub mod menu;
pub mod merge;
pub mod names;
pub(crate) mod only_here;
pub mod ownership;
pub(crate) mod path_lock;
pub mod paths;
pub(crate) mod prune;
pub mod reconcile;
pub mod registry;
pub mod release;
pub mod removal;
pub mod restore;
pub mod review_bases;
pub mod settings;
pub mod setup_claim;
pub mod snapshots;
pub mod texts;
pub(crate) mod trash;

pub(crate) use mixdog_rt::time::now_ms;

/// A git read that leaves the index file as it is: the cleanup compares that file's stamp across its checks.
pub(crate) fn no_index_refresh() -> crate::git::RunOptions {
    crate::git::RunOptions { extra_env: vec![("GIT_OPTIONAL_LOCKS".into(), "0".into())], ..crate::git::RunOptions::default() }
}

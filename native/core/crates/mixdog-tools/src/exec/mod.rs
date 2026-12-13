//! `shell` and `task` front ends over the process manager (T §3.5–3.6).

use std::time::Duration;

mod admission;
pub(crate) mod archive;
mod bashism;
mod benign;
pub mod codepage;
mod compact;
mod cover;
mod delivery;
mod direct;
mod env;
pub use env::session_scratch_dir;
mod fold;
mod guard;
mod hoist;
mod hygiene;
mod invocation;
mod jobs;
pub mod path_locks;
mod psfix;
pub(crate) mod scan;
pub(crate) mod settle;
mod shell;
mod shell_choice;
pub mod shell_control;
mod snapshot;
mod spill;
mod standby;
mod task;
mod text;
mod wake;
mod warning;

pub use admission::LocalShellAdmission;
pub use admission::ShellAdmission;
pub use admission::ShellAdmissionError;
pub use admission::ShellLease;
pub use cover::COVERING_TOOLS;
pub(crate) use delivery::parse_int_prefix;
pub use fold::fold_carriage_return_frames;
pub use fold::fold_consecutive_duplicate_lines;
pub use guard::SHELL_FILE_READ_NOTE;
pub use hoist::ExtSyntax;
pub use hoist::ScriptSyntax;
pub use invocation::POWERSHELL_BOOTSTRAP;
pub use invocation::SkillRuntime;
pub use invocation::skill_launcher_dir;
pub use jobs::ElevationGate;
pub use jobs::ExecConfig;
pub use jobs::ExecRuntime;
pub use jobs::FixedShell;
pub use jobs::IoLanes;
pub use jobs::Job;
pub use jobs::JobOutputChunk;
pub use jobs::JobStatus;
pub use jobs::OsPromptElevation;
pub use jobs::ShellSource;
pub use jobs::SurvivorWatch;
pub use jobs::Survivors;
pub use jobs::TaskNotifier;
pub use jobs::WaitedSilence;
pub use jobs::most_significant_duration;
pub use jobs::signal_name;
pub use shell::ForeignShellTool;
pub use shell::ShellTool;
pub use shell_control::ShellControl;
pub use shell_control::StoppableJob;
pub use task::AgentTaskCancellation;
pub use task::AgentTaskRow;
pub use task::AgentTaskView;
pub use task::AgentTasks;
pub use task::TaskTool;
pub(crate) use task::describe_type;
pub(crate) use task::normalize_string_list_args;
pub use task::task_call_mutates;
pub use text::escape_harness_tags;
pub use wake::QueuedWake;
pub use wake::WakeHub;
pub use wake::WakeReason;

/// How long a cancel waits to see the process exit.
pub(crate) const KILL_VERIFY: Duration = Duration::from_secs(5);

#[cfg(test)]
mod tests;

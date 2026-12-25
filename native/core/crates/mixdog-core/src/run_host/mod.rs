//! Real host-side implementations of the agent run loop's environment seams.

pub mod admission;
pub mod agent_dispatch;
pub mod agent_home_deps;
pub mod assemble;
pub mod dispatch_sessions;
pub mod factory;
mod failed_turn_rewind;
#[cfg(test)]
mod first_message_files_tests;
#[cfg(any(test, feature = "test-support"))]
pub mod fixture_fs;
pub mod home_directory;
pub mod ledger_source;
pub mod manual_compaction;
pub mod mcp_fold;
#[cfg(test)]
mod mixy_readers_tests;
pub mod prewarm;
#[cfg(test)]
mod process_tests;
pub mod prompt_intake;
pub mod provider_status_reader;
pub mod quota_history;
pub mod rearm;
pub mod resume_tools;
pub mod route_surface;
pub mod rules;
pub mod run_approvals;
pub mod sent_list;
pub mod session_tools;
#[cfg(test)]
mod shipped_front_tests;
pub mod tool_exposure;
pub mod tool_surface;
pub mod usage_stats_feed;
pub mod watchdog;
pub use mixdog_agent::message_row;
pub use mixdog_core_host_adapters::{
    accounting_scope, builder_env, code_graph_prewarm, config_hosts, cycle1_dispatch, hop_bindings, host_info, isolated_processes, ladder_sources, live_turn,
    local_models, model_proxy_pc, process, proxy_providers, quota_channel, quota_usage, reactions, session_cache_opts, single_flight, step_judge,
    thinking_binding, vault,
};
pub use mixdog_core_host_media::{attachment_placement, attachment_reference, attachment_store, media, media_route};
pub mod agent_activity;
pub mod agent_board;
pub mod agent_inputs;
#[cfg(test)]
mod agent_send_cold_tests;
pub mod agent_send_world;
pub mod agent_spawn_world;
pub mod agent_variants;
pub mod agent_world;
pub mod auto_effort;
pub mod boot;
pub mod bot_work_summaries;
pub mod builtin_agent_prompt;
pub mod compact_hooks;
pub mod compaction_follow;
pub mod compaction_redactor;
pub mod compaction_world;
pub mod compactors;
pub mod compose_parts;
pub mod context_world;
pub mod deferred_manifest;
mod deferred_select;
pub mod desktop_notices;
pub mod directory_sessions;
pub mod explorer_env;
pub mod explorer_host;
pub mod goal_reminder_compactor;
pub mod graph_cache;
#[cfg(test)]
mod grep_args;
pub mod group_usage_tokens;
pub mod handoff_env;
pub mod heartbeat_parts;
pub mod hooks;
pub mod host_seams;
pub mod image_supply;
pub mod inheritance_fit;
pub mod late;
pub mod late_agent_port;
pub mod late_chats;
pub mod late_routine_sessions;
pub mod legacy_goal_todos;
pub mod lifecycle_hooks;
pub mod live_gauge;
pub mod main_route;
mod maintenance;
pub mod mcp_seams;
pub mod member_names;
#[cfg(test)]
mod native_request_tools_tests;
pub mod native_tools;
pub mod next_request_source;
#[cfg(test)]
mod offload_prune_behaviour_tests;
pub mod pool_inputs;
#[cfg(test)]
mod pool_store_tests;
#[cfg(test)]
mod presend_goal_reminder_tests;
pub mod prompt_rebuild;
pub mod prompt_session;
pub mod quiet_watch;
pub mod read_snapshots;
pub mod recipient_media;
pub mod request_snapshot;
pub mod result_reuse;
#[cfg(test)]
mod result_reuse_session_tests;
pub mod retiring_compactor;
pub mod retry;
pub mod room_approvals;
pub mod room_daemon;
pub mod room_files;
pub mod room_labels;
pub mod room_list;
pub mod room_publication;
pub mod route_change;
pub mod route_config;
pub mod route_schema;
pub mod route_start;
pub mod routine_host;
pub mod rules_lead;
pub mod run_seams;
pub mod session_catalog;
pub mod session_reactions;
pub mod settings;
pub mod settings_changes;
pub mod shell_jobs;
pub mod side_question_store;
pub mod side_requests;
pub mod side_wiring;
pub mod skill_session;
pub mod steer;
pub mod summary_host;
#[cfg(test)]
mod summary_mode_tests;
pub mod summary_routes;
pub mod surface_host;
pub mod tail;
pub mod task_report_store;
pub mod thread_todos;
pub mod tidy_write_host;
pub mod title_completion;
pub mod tool_availability;
pub mod tool_exclusions;
pub mod tool_migration;
pub mod tool_pool;
pub mod tool_progress;
#[cfg(test)]
mod tool_surface_rules_tests;
pub mod turn_inputs;
pub mod turn_judge;
pub mod turn_liveness;
pub mod turn_path;
pub mod turn_reminders;
pub mod turn_settings;
pub mod unattended;
#[cfg(test)]
mod usage_stats_entries_tests;
pub mod warm_ports;
pub mod workflow_surface;

//! Production implementations of the `DomainSeams` inputs of `compose_domains`.

pub use mixdog_daemon_domain_hosts::browser_surfaces;
pub use mixdog_daemon_domain_hosts::caches;
pub use mixdog_daemon_domain_hosts::feature_effects;
pub use mixdog_daemon_domain_hosts::git;
pub use mixdog_daemon_domain_hosts::media_status;
pub use mixdog_daemon_domain_hosts::notification_clicks;
pub use mixdog_daemon_domain_hosts::notify_producer;
pub use mixdog_daemon_domain_hosts::office_fonts;
pub use mixdog_daemon_domain_hosts::relay_files;

pub mod agent_effects;
pub mod automation_setup;
pub mod channel_stack;
pub mod doctor;
pub mod hook_status;
pub mod notify_sources;
pub mod plugin_announce;
pub mod profile_changes;
pub mod remote;
pub mod settings_effects;
pub mod thread_progress_hints;

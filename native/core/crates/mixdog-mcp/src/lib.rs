//! MCP client hub, skills, plugins and the hooks catalog (T §4–§5; LR §8.3; SPEC R41).
//!
//! Elicitation, sampling and roots requests from servers are answered with the typed
//! `unsupported` error and no capability is advertised (D-ELICIT: later). Every server
//! connection is independent of every other.

pub mod admission;
mod ajv_formats;
mod ajv_stack;
pub mod config;
pub mod connector_accounts;
pub use mixdog_tools::orch::connector_instructions;
pub mod connector_merges;
pub mod connector_model;
pub mod connector_transport;
pub mod connectors;
pub mod containment;
pub mod cross_spawn;
pub mod deadlines;
pub mod declaration_cache;
mod ecma_pattern;
pub mod extension_service;
pub mod gmail_app_password;
pub mod gmail_verify;
pub mod google_mcp;
pub mod hook_bus;
pub mod hook_runner;
pub mod hooks;
pub mod http;
pub mod hub;
pub mod launcher;
pub mod mail_reads;
pub mod mcp_error_codes;
pub mod mcp_glue;
pub mod mcp_logins;
pub mod mcp_secrets;
pub mod mcp_server_input;
pub mod mcp_service;
pub mod naming;
pub mod oauth;
pub mod outbound;
pub mod output_schema;
pub mod permissions;
pub mod plugin_admin;
pub mod plugin_servers;
pub mod plugin_status;
pub mod plugins;
pub mod policy;
pub mod pre_tool;
pub mod result;
pub mod rpc;
pub mod scope_runtime;
pub mod scopes;
#[cfg(feature = "test-support")]
pub mod scripted;
pub mod server;
pub mod setup_actions;
pub mod setup_runtime;
pub mod sign_in_notice;
pub mod skill_catalog;
pub mod skill_deps;
mod skill_flow;
pub mod skill_frontmatter;
pub mod skill_port;
pub mod skill_select;
pub mod skill_state;
pub mod skills;
pub mod skills_service;
pub mod skills_watch;
pub mod sse;
pub mod stdio;
pub mod tools;
pub mod transport;
pub use mixdog_js::uv_error;
pub mod ws;

pub use config::McpServerConfig;
pub use hub::McpHub;
pub use server::McpIo;
pub use server::McpServer;

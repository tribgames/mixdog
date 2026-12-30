//! The shared statistics (`stats/*`): what the person who takes part shares of each day, and the published figures the
//! statistics window shows. `mixdog-ledger`'s `share` keeps the consent and the counted requests; here the day is summed
//! ([`report`]) from the names of the built-in catalogues alone ([`catalogue`]), sent and fetched ([`house`]) over the
//! server's interface ([`server`]), with what only the running app knows ([`host`]) and what still stands of the code its
//! agents wrote ([`code`]).

pub mod catalogue;
pub mod code;
pub mod host;
pub mod house;
pub mod people;
mod published;
pub mod report;
mod server;
pub mod service;
#[cfg(test)]
mod tests;

use mixdog_core::run_host::native_tools::PathExists;

/// Set where the programs of a release are built (`.github/workflows/mixdogd-build.yml`, `released`) and those of the owner's own
/// deployment (`apps/desktop/scripts/deploy-core-artifact.mjs`), and nowhere else.
const RELEASED: bool = match option_env!("MIXDOG_STATS_RELEASE") {
    Some(set) => !set.is_empty(),
    None => false,
};

/// The statistics server, without a slash at its end.
const OPEN_SERVER: &str = "https://bi.mixdog.ai";

/// The server this core talks to. A core that is not a release's has none: the feature is hidden there, nothing is counted and
/// nothing is asked of anybody.
pub const SERVER: &str = if RELEASED { OPEN_SERVER } else { "" };

/// `server`, or none for a core that serves a checkout (`dev:isolated`, a capture): one built with the address, as the owner's own
/// deployment is, may be started there too.
pub async fn server_at(server: &'static str, package_root: &std::path::Path, files: &dyn PathExists) -> &'static str {
    if server.is_empty() || files.exists(&package_root.join(".git")).await { "" } else { server }
}

/// The Ed25519 keys a published file may be signed with (base64url): the one in use and the next, so that a key can be exchanged
/// without a gap.
pub const PUBLIC_KEYS: &[&str] = &["KEQCCH3rQQeeDfa6DLQfQrqSfxO22z7C53775lxK1Js", "nB5yLApiDfr9BBwztw9ya7ygZM3gqFYuc3u1JSOJ9XA"];

const DOMAIN: &str = "stats";

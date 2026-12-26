//! The shared statistics (`stats/*`): what the person who takes part shares once a day, and the published figures the
//! statistics window shows. `mixdog-ledger`'s `share` keeps the consent and the counted requests; here the day is summed
//! ([`report`]) from the names of the built-in catalogues alone ([`catalogue`]), sent, deleted and fetched ([`house`]) over the
//! server's interface ([`server`]), with what only the running app knows ([`host`]) and what still stands of the code its
//! agents wrote ([`code`]).

pub mod catalogue;
pub mod code;
pub mod host;
pub mod house;
mod published;
pub mod report;
mod server;
pub mod service;
#[cfg(test)]
mod tests;

/// The address of the statistics server, without a slash at its end. Empty: there is none, so the feature is hidden, nothing
/// is counted and nothing is asked of anybody.
pub const SERVER: &str = "";

/// The Ed25519 keys a published file may be signed with (base64url): the one in use and, once it is known, the next, so that a
/// key can be exchanged without a gap. This one signs the invented samples of the server's repository and nothing else; it is
/// replaced together with [`SERVER`].
pub const PUBLIC_KEYS: &[&str] = &["b7Nol7wDqMVn4oAn6IChpe0FDpMXi4lQ4Um8g1AOyaE"];

const DOMAIN: &str = "stats";

//! Group rooms, agent home threads, agent memory front end and the agent pool section.
//!
//! Record mutation of rooms runs under the one `global("room")` writer (`records::Rooms`); agent
//! home and agent memory are serialized per agent (`mixdog_rt::KeyedChains`), so different agents
//! never wait on each other.

pub mod calls;
pub mod catalog_rows;
pub mod config;
pub mod exchange;
pub mod exchange_run;
#[cfg(any(test, feature = "test-support"))]
pub mod exchange_script;
pub mod home;
pub mod live;
pub mod maintainer;
pub mod member_turn;
pub mod memory;
pub mod memory_control;
pub mod pool;
pub mod preview;
pub mod ready;
pub mod rebuild;
pub mod records;
pub mod room_ask;
pub mod room_hosts;
pub mod room_relay;
pub mod row_message;
pub mod rows;
pub mod runner;
pub mod service;
pub mod sessions;
pub mod store;
pub mod supervisor;
#[cfg(test)]
mod supervisor_feature_tests;
pub mod turn_answer;
pub mod turn_host;
pub mod turn_post;
pub mod turn_prompt;
pub mod usage;
pub mod user_send;

#[derive(Clone, Debug, thiserror::Error, PartialEq, Eq)]
pub enum RoomError {
    /// A value of the wrong kind (Node throws a `TypeError`).
    #[error("{0}")]
    Invalid(String),
    /// A value outside its allowed range (Node throws a `RangeError`).
    #[error("{0}")]
    OutOfRange(String),
    #[error("{0}")]
    NotFound(String),
    /// A stale list revision: list again.
    #[error("precondition failed: {0}")]
    PreconditionFailed(String),
    #[error("{0}")]
    Port(String),
    /// A refusal Node threw as a plain `Error` (`agent-room-messages.ts` `acceptSend`): its message is the whole answer.
    #[error("{0}")]
    Refused(String),
    /// A file of a user's message the room does not take in, under the code a client words.
    #[error("{}", .0.reason)]
    FileRefused(member_turn::SubmitRefusal),
    /// `ROOM_MEMBER_SWITCHED_OFF` (`room-error-codes.ts:22-24`): a message names a member whose bot is switched off; the
    /// member's display name.
    #[error("\"{0}\" is switched off.")]
    SwitchedOff(String),
}

//! The office engine: the Word, Excel, PowerPoint and PDF tool's contract, and what runs it.
//!
//! [`capabilities`] holds the model-facing contract as checked-in data (the operation catalogue, input signatures,
//! aliases and the tool definition) with typed lookups over it.
//! [`snapshot`] reads a session's document as the model sees it: page
//! requests and cursors, the review of what the document says to the agent, query, the snapshot contract.
//! [`inspect`] answers `issues`, `validate`, `get` and `query`; [`inline_audit`] is the measured read
//! that rides on every mutating action.
//! [`render`] draws a session's document: the export to a PDF, the page images,
//! the review token, the whole-result cache and the page-by-page reuse of a deck.
//! [`author`] creates and authors a document, [`batch`] and [`transactions`] apply a batch of operations and keep its undo,
//! [`actions`] is `qa`, `finalize`, `save` and `close`; [`dispatch`] answers one call of the tool; [`engine`] is the entry point a process calls.

// `eprintln!` panics when its write fails, and a panic ends the process.
#![cfg_attr(not(test), deny(clippy::print_stderr))]

pub mod bounded;
pub mod capabilities;
pub mod digest;

pub mod actions;
pub mod author;
pub mod batch;
pub mod contracts;
pub mod describe;
pub mod dispatch;
pub mod engine;
/// The Hangul (.hwp, .hwpx) backend: fields, table cells and text through `mixdog-hwp`.
pub mod hwp;
pub mod inline_audit;
pub mod inspect;
pub mod render;
pub mod session;
pub mod snapshot;
/// The CSV/TSV backend: parsing, edits, snapshots and validation.
pub mod tabular;
pub mod transactions;

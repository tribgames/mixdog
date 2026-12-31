//! Memory over Postgres: curated core memory (`memory` tool), generated
//! history and `recall`, session transcript search, and the embeddings behind
//! semantic recall.

pub mod access;
pub mod boot;
pub mod clean;
pub mod conversation;
pub mod core;
pub mod cycles;
pub mod deleted;
pub mod embed;
pub mod error;
pub mod ingest;
pub mod ingest_shape;
pub mod ko_morph;
pub mod lifecycle;
mod marked;
pub mod pg;
pub mod project;
pub mod query_terms;
pub mod recall;
mod recaps;
pub mod reindex;
pub mod reply;
pub mod runtime;
pub mod schema;
pub mod sensitive;
pub mod service;
pub mod session_search;
pub mod status;
pub mod thread_search;
pub mod tool;
pub mod trace;
pub mod transcript;

#[cfg(test)]
mod tests;

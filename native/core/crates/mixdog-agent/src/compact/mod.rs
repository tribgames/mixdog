//! Conversation compaction, behind the loop's [`Compactor`](crate::env::Compactor): the token meter, the rebuild, what stands
//! for the rows that leave (a running summary, recaps and a work note) and the execution-tail archive.

pub mod blob_reads;
pub mod combined;
pub mod compactor;
pub mod conversation;
pub mod dropped;
mod dropped_commits;
pub mod estimate;
pub mod execution_tail;
pub mod file_restore;
pub mod fresh;
pub mod history;
pub mod image;
pub mod ingest;
pub mod kept;
pub mod lanes;
pub mod messages;
pub mod observation;
pub mod prep;
pub mod pressure;
pub mod recap;
pub mod redact;
pub mod running;
pub mod settings;
pub mod settings_service;
pub mod sizes;
pub mod skills;
pub mod summary;
pub mod summary_run;
pub mod text_utils;
pub mod tool_schema;
pub mod triggers;

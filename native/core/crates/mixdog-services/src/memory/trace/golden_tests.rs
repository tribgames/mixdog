//! The trace store's SQL and bound rows equal what Node's `trace-store.mjs` sends, replayed from
//! `fixtures/agent-trace/trace-store-golden.json` (benchmarks/rust-core/recorders/
//! record-trace-store.mjs). No database runs.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test fixture I/O")]

use super::TraceStore;

/// The close queues the rows still waiting on the 5 s feed timer, so none is lost at shutdown (the write itself fails here: the database cuts every connection).
#[tokio::test]
async fn closing_the_store_takes_the_rows_waiting_on_the_feed_timer() {
    use crate::memory::pg::db::{Db, Schema};
    mixdog_rt::testing::tokens();
    // Not a closed port: Windows tries one for 2 s before it refuses, at every connect.
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { while listener.accept().await.is_ok() {} });
    let store = TraceStore::for_test(std::sync::Arc::new(Db::unconnected(
        &crate::memory::pg::db::Served::at(port, std::path::Path::new("pgdata")),
        Schema::Memory,
        crate::memory::lifecycle::Scope::new(),
    )));
    mixdog_trace::RowSink::row(&store, &serde_json::Map::new(), 1);
    assert_eq!(store.feed_rows(), 1, "the row waits on the feed timer");
    store.close(2).await;
    assert_eq!(store.feed_rows(), 0, "the close took it");
}

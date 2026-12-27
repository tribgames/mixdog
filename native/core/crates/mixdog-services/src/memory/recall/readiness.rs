//! Recall computes the requested vector, including on a cold host. The cold
//! wait and cancellation bound the caller, not the admitted calculation. The rows still waiting for a vector are embedded behind the
//! query on the same host, for the next search: no search waits for them.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::memory::embed::provider::EmbeddingProvider;
use crate::memory::ingest::embed_flush::RawEmbedFlush;
use crate::memory::recall::QueryEmbedder;

/// `RECALL_COLD_EMBED_WAIT_MS`: `envNonNegativeInt('MIXDOG_RECALL_COLD_EMBED_WAIT_MS', 3_000)` (`shared/env.mjs:26`).
pub fn cold_embed_wait() -> Duration {
    let parsed = std::env::var("MIXDOG_RECALL_COLD_EMBED_WAIT_MS").ok().and_then(|text| {
        let n = mixdog_js::string_to_number(&text).floor();
        (n.is_finite() && n >= 0.0).then_some(n)
    });
    Duration::from_millis(parsed.map_or(3_000, |n| n as u64))
}

/// The product's embedder for recall. Secondary processes cannot submit model work.
#[derive(Clone)]
pub struct RecallEmbedder {
    provider: Arc<EmbeddingProvider>,
    can_compute: bool,
    db: Option<crate::memory::pg::db::Db>,
    rows: Option<Arc<RawEmbedFlush>>,
}

impl RecallEmbedder {
    pub fn new(provider: Arc<EmbeddingProvider>, secondary: bool) -> Self {
        Self { provider, can_compute: crate::tool_state::onnx_runtime_supported() && !secondary, db: None, rows: None }
    }

    pub(crate) fn with_schema(mut self, db: crate::memory::pg::db::Db) -> Self {
        self.db = Some(db);
        self
    }

    /// Each search has the rows `flush` finds waiting embedded behind its query.
    pub(crate) fn with_rows(mut self, flush: Arc<RawEmbedFlush>) -> Self {
        self.rows = Some(flush);
        self
    }

    pub(crate) async fn query_vector_with_wait(
        &self,
        text: &str,
        cancel: &CancellationToken,
        wait: Duration,
    ) -> crate::memory::error::Result<Option<Vec<f32>>> {
        if !self.can_compute {
            return Ok(None);
        }
        if cancel.is_cancelled() {
            return Err(crate::memory::recall::aborted());
        }
        let (cold, work) = self.provider.admit_query(text);
        // Taken with the query, so its host is still up for the rows behind it.
        let behind = self.rows.as_ref().map(|rows| (rows, self.provider.document_demand()));
        let vector = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(crate::memory::recall::aborted()),
            result = work => match result {
                Ok(Some(vector)) => Some(vector),
                Ok(None) => return Ok(None),
                Err(error) => {
                    tracing::warn!(%error, "recall embedding failed; searching text");
                    return Ok(None);
                }
            },
            // The provider owns admitted work in a task. Let it compute and
            // cache this query even when the recall goes on with text only.
            () = mixdog_rt::time::sleep(wait), if cold => None,
        };
        if let Some((rows, host)) = behind {
            rows.embed_waiting(host);
        }
        if let (Some(vector), Some(db)) = (&vector, &self.db) {
            tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(crate::memory::recall::aborted()),
                result = async {
                    let client = db.client().await?;
                    crate::memory::schema::record_vector_dims(&client, vector.len()).await
                } => result?,
            }
        }
        Ok(vector)
    }
}

#[async_trait]
impl QueryEmbedder for RecallEmbedder {
    async fn query_vector(&self, text: &str, cancel: &CancellationToken) -> crate::memory::error::Result<Option<Vec<f32>>> {
        self.query_vector_with_wait(text, cancel, cold_embed_wait()).await
    }
}

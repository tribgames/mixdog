//! The input-count seam: a provider with a counting call of its own that generates nothing and bills nothing offers it
//! through [`ProviderAdapter::input_count`], so a figure of the request's fixed parts is the provider's own.
//!
//! [`ProviderAdapter::input_count`]: super::provider::ProviderAdapter::input_count

use std::sync::Arc;

use async_trait::async_trait;

use super::provider::ModelRequest;
use super::provider::ProviderAdapter;
use super::provider::ProviderError;

/// Where the counts of one session's request go.
pub enum CountOn {
    /// The adapter asked: it sends on one account.
    This,
    /// The engine of the account the session's next send goes out on, fixed to it.
    Account(Arc<dyn ProviderAdapter>),
    /// No account is known to take that send now: nothing is counted.
    Nowhere,
}

#[async_trait]
pub trait InputCount: Send + Sync {
    /// Whether the call counts for `model`.
    fn counts(&self, _model: &str) -> bool {
        true
    }

    /// Where counts for the session of `send` go, by the rule its sends are placed by. Resolved once for all the counts of
    /// one batch, so that a batch is never split over accounts.
    async fn count_on(&self, _send: &ModelRequest) -> Result<CountOn, ProviderError> {
        Ok(CountOn::This)
    }

    /// The input tokens of `request`: one call on the account a send of it would use, never retried.
    async fn count_input(&self, request: &ModelRequest) -> Result<u64, ProviderError>;
}

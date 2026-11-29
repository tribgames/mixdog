//! Why a provider's listed rows are not its whole answer (`providers/catalog-failures.mjs`): the failure its latest
//! listing stated, carried with the rows in the provider's status, so a view that lists the models says WHY (expired key,
//! spent credits, a config with nothing enabled) from the same read instead of showing a silent 0/0.
//!
//! A view is told only a reason the user can act on, one that comes back unchanged until they do
//! ([`ProviderError::user_can_act`], decided where the cause arose). A transient one (a lost connection, a timeout, a 5xx,
//! a catalog not read yet) is only logged: the catalog asks again on its own schedule.

use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ProviderError;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use serde_json::json;

use crate::service::error_text::ErrorView;
use crate::service::error_text::safe_error_details;

/// Why a provider's rows are not its whole answer, as its listing stated it. Two reasons are the same when they say the same:
/// the error behind one is in memory only.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListingReason {
    /// The source's sentence as it stated it, with secrets removed and nothing else changed.
    pub message: String,
    /// `providerErrorKind(error)`: `{ kind, code, status, retryAfterMs, resetAt }`.
    pub error_kind: Value,
    /// The user can act on it: a view tells it.
    pub told: bool,
    /// A listing answered it; `false` for one that has not answered yet (still running past its deadline).
    pub answered: bool,
    /// What classifies the failure, kept with the snapshot so a reason read back from disk is the same failure
    /// ([`Self::failure`]); absent in a snapshot an older build wrote.
    #[serde(default)]
    pub kind: Option<ErrorKind>,
    #[serde(default)]
    pub status: Option<u16>,
    #[serde(default)]
    pub code: Option<String>,
    /// The failure whole, as the listing stated it (in memory only).
    #[serde(skip)]
    pub error: Option<ProviderError>,
}

impl PartialEq for ListingReason {
    fn eq(&self, other: &Self) -> bool {
        (&self.message, &self.error_kind, self.told, self.answered) == (&other.message, &other.error_kind, other.told, other.answered)
    }
}

impl Eq for ListingReason {}

impl ListingReason {
    /// What a listing that answered stated (`recordProviderCatalogOutcome(name, error)`); one that passes by itself is logged.
    pub fn answered(provider: &str, error: &ProviderError) -> Self {
        let reason = Self::of(error, true);
        if !reason.told {
            tracing::warn!(provider, kind = ?error.kind, "[provider] model list failed, asked again later: {}", reason.message);
        }
        reason
    }

    /// A listing that has not answered yet: the catalog's own deadline passed while it runs.
    pub fn unanswered(error: &ProviderError) -> Self {
        Self::of(error, false)
    }

    fn of(error: &ProviderError, answered: bool) -> Self {
        let view = ErrorView::from(error);
        let kind = view.descriptor.unwrap_or_else(crate::service::error_text::Descriptor::unknown);
        let error_kind = json!({
            "kind": kind.kind,
            "code": kind.code,
            "status": kind.status,
            "retryAfterMs": kind.retry_after_ms,
            "resetAt": kind.reset_at,
        });
        let message = safe_error_details(&error.message);
        let mut error = error.clone();
        error.message.clone_from(&message);
        Self {
            message,
            error_kind,
            told: error.user_can_act(),
            answered,
            kind: Some(error.kind),
            status: error.status,
            code: error.code.clone(),
            error: Some(error),
        }
    }

    /// The reason a v1.5.0 snapshot kept as its text alone: nothing states whether the user can act on it, so it is
    /// not told, and the provider's next listing replaces it.
    pub fn of_v150(message: String) -> Self {
        let unknown = crate::service::error_text::Descriptor::unknown();
        let error_kind = json!({
            "kind": unknown.kind,
            "code": unknown.code,
            "status": unknown.status,
            "retryAfterMs": unknown.retry_after_ms,
            "resetAt": unknown.reset_at,
        });
        Self { message, error_kind, told: false, answered: true, kind: None, status: None, code: None, error: None }
    }

    /// The failure this reason states: the listing's own while it is in memory, else the same failure from what the
    /// snapshot kept of it.
    pub fn failure(&self) -> ProviderError {
        if let Some(error) = &self.error {
            return error.clone();
        }
        let mut error = ProviderError::new(self.kind.unwrap_or(ErrorKind::Unknown), DeliveryState::NotSent);
        error.status = self.status;
        error.code.clone_from(&self.code);
        error.message.clone_from(&self.message);
        error.lasting = self.told;
        error
    }

    /// `providerCatalogFailure(name)` of this reason: `{ message, errorKind }` when the user can act on it.
    pub fn view(&self) -> Option<Value> {
        self.told.then(|| json!({ "message": self.message, "errorKind": self.error_kind }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mixdog_core_api::domain::provider::DeliveryState;
    use mixdog_core_api::domain::provider::ErrorKind;

    fn failed(kind: ErrorKind, message: &str) -> ProviderError {
        let mut error = ProviderError::new(kind, DeliveryState::NotSent);
        error.message = message.to_owned();
        error
    }

    /// A view is told a reason the user can act on, never a transient one; both are carried with the rows.
    #[test]
    fn only_a_reason_the_user_can_act_on_is_told() {
        let passing = ListingReason::answered("p", &failed(ErrorKind::Transient, "The provider did not answer in time"));
        assert_eq!((passing.view(), passing.message.as_str()), (None, "The provider did not answer in time"));
        let refused = ListingReason::answered("p", &failed(ErrorKind::Auth, "Signed out of the provider."));
        assert_eq!(refused.view().map(|view| view["message"].clone()), Some(json!("Signed out of the provider.")));
    }

    /// Regression: a cause its source marks lasting is told whatever its kind leaves the retry ladder to decide (a credential
    /// file that cannot be read, a model list that is not JSON), while a genuine timeout of the same kind is not.
    #[test]
    fn a_lasting_cause_is_told_whatever_its_kind() {
        let mut unreadable = failed(ErrorKind::Transient, "the stored login cannot be read");
        unreadable.lasting = true;
        let mut not_json = failed(ErrorKind::Unknown, "Unexpected token '<'");
        not_json.lasting = true;
        assert!(ListingReason::answered("p", &unreadable).told && ListingReason::answered("p", &not_json).told);
        assert!(!ListingReason::answered("p", &failed(ErrorKind::Unknown, "discovery timed out")).told);
    }
}

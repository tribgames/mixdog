//! What request builders need to know about a model and cannot read from the
//! wire. The catalog supplies it; no adapter infers it from the model name.

use std::sync::Arc;

use mixdog_protocol::ProviderId;
use serde_json::Value;
use serde_json::json;

use super::listing::ListingLookup;
use super::modelsdev_source::ModelsDevSource;
use super::record::ModelRecord;
use super::record::Thinking;
use super::store::ProviderCatalog;
use crate::effort::effort_options_for;
use crate::providers::compat::profile::Wire;
use crate::providers::compat::wire_route::wire_of_package;
use crate::service::admin_models::provider_model_cache_row;
use crate::service::model_listing::listing_value;

pub trait ModelTraits: Send + Sync {
    /// The wire family of `model`; `None` when the catalog does not state it.
    fn family(&self, model: &str) -> Option<String>;
    /// The effort ladder the provider states for `model`, as its picker offers it; [`Thinking::Unspecified`] when it
    /// states none, whatever the picker suggests.
    fn thinking(&self, model: &str) -> Thinking;
    /// The wire models.dev assigns the model through its SDK package: the
    /// `catalog_wire` input of `resolve_wire`. `None` when the catalog has
    /// no row or no package for it, so a gateway model without a row falls
    /// through to the later tiers.
    fn catalog_wire(&self, _model: &str) -> Option<Wire> {
        None
    }
    /// False only when the catalog states output modalities and text is not
    /// among them (image, embedding, speech models): such a model is left out
    /// of the picker. Unstated modalities keep the model.
    fn outputs_text(&self, _model: &str) -> bool {
        true
    }
}

/// [`ModelTraits`] read from the catalog snapshot of one provider, and from
/// the models.dev layer for what the provider's own row does not state (a
/// gateway lists other providers' models under their ids). Each call is one
/// atomic load; it never waits on a refresh.
pub struct CatalogTraits {
    catalog: Arc<ProviderCatalog>,
    provider: ProviderId,
    models_dev: Option<Arc<ModelsDevSource>>,
    /// The resident tables the provider's own catalog entry is read from for a model whose row states no ladder.
    listing: Option<ListingLookup>,
}

impl CatalogTraits {
    pub fn new(catalog: Arc<ProviderCatalog>, provider: ProviderId) -> Self {
        Self { catalog, provider, models_dev: None, listing: None }
    }

    /// Reads what the provider's row leaves unstated from `source`'s resident layer.
    pub fn with_models_dev(mut self, source: Arc<ModelsDevSource>) -> Self {
        self.models_dev = Some(source);
        self
    }

    /// Reads the provider's own catalog entry from `listing`'s resident tables for a model whose row states no ladder.
    pub fn with_listing(mut self, listing: ListingLookup) -> Self {
        self.listing = Some(listing);
        self
    }

    /// `effortOptionsFor` over `row` as the picker reads it.
    fn ladder(&self, row: &Value) -> Thinking {
        let row = Value::Object(provider_model_cache_row(self.provider.as_str(), row, false));
        match effort_options_for(self.provider.as_str(), &row, None) {
            levels if levels.is_empty() => Thinking::Unspecified,
            levels => Thinking::Levels(levels),
        }
    }
}

impl CatalogTraits {
    /// `read` over the provider's own row, else over the layer's row for the model.
    fn stated<R>(&self, model: &str, read: impl Fn(&ModelRecord) -> Option<R>) -> Option<R> {
        let snapshot = self.catalog.snapshot();
        let own = snapshot.models_of(&self.provider).iter().find(|record| record.id == model).and_then(&read);
        own.or_else(|| {
            let layer = self.models_dev.as_ref()?.current()?;
            layer.find(&self.provider, model).as_ref().and_then(read)
        })
    }
}

impl ModelTraits for CatalogTraits {
    fn catalog_wire(&self, model: &str) -> Option<Wire> {
        self.stated(model, |r| r.npm.clone()).and_then(|package| wire_of_package(Some(&package)))
    }

    fn outputs_text(&self, model: &str) -> bool {
        self.stated(model, |r| (!r.output_modalities.is_empty()).then(|| r.output_modalities.iter().any(|m| m == "text"))).unwrap_or(true)
    }

    fn family(&self, model: &str) -> Option<String> {
        self.stated(model, |r| r.family.clone())
    }

    /// `effortOptionsFor` over the picker row of the provider's own record when it states its ladder (its listing did, or
    /// the listing settled it from the catalog entry or an exact saved statement); else over the ladder the provider's own
    /// resident catalog entry declares, before any listing as well. A lent or unmarked ladder checks nothing.
    fn thinking(&self, model: &str) -> Thinking {
        let snapshot = self.catalog.snapshot();
        if let Some(record) = snapshot.models_of(&self.provider).iter().find(|record| record.id == model && record.efforts_stated) {
            return self.ladder(&listing_value(record));
        }
        match self.listing.as_ref().and_then(|listing| listing.declared_effort(self.provider.as_str(), model)) {
            Some(entry) => self.ladder(&json!({ "id": model, "reasoningOptions": [entry] })),
            None => Thinking::Unspecified,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::CatalogSnapshot;
    use crate::catalog::ModelRecord;
    use crate::catalog::record::ReasoningOption;

    /// A stated ladder is the one the picker offers for the row (the effort option, else the listed levels); a ladder the
    /// provider does not state is no ladder.
    #[test]
    fn traits_come_from_the_catalog_record() {
        let ladder = vec![ReasoningOption { kind: "effort".into(), values: vec!["Low".into(), "high".into(), "xhigh".into()] }];
        let mut record = ModelRecord::new("g".into(), "gemini-x");
        record.family = Some("gemini".into());
        record.efforts_stated = true;
        record.picker.reasoning_options = ladder.clone();
        let mut listed = ModelRecord::new("g".into(), "gemini-y");
        listed.efforts_stated = true;
        listed.reasoning_efforts = vec!["low".into(), "medium".into()];
        let mut suggested = ModelRecord::new("g".into(), "gemini-s");
        suggested.picker.reasoning_options = ladder;
        let mut snapshot = CatalogSnapshot::default();
        snapshot.models.insert("g".into(), vec![record, listed, suggested, ModelRecord::new("g".into(), "gemini-z")]);
        let traits = CatalogTraits::new(Arc::new(ProviderCatalog::new(snapshot)), "g".into());
        assert_eq!(traits.family("gemini-x").as_deref(), Some("gemini"));
        assert_eq!(traits.thinking("gemini-x"), Thinking::Levels(vec!["low".into(), "high".into(), "xhigh".into()]));
        assert_eq!(traits.thinking("gemini-y"), Thinking::Levels(vec!["low".into(), "medium".into()]));
        assert_eq!(traits.thinking("gemini-s"), Thinking::Unspecified);
        assert_eq!(traits.thinking("gemini-z"), Thinking::Unspecified);
        assert_eq!(traits.family("unknown"), None);
        assert_eq!(traits.catalog_wire("gemini-x"), None);
        assert!(traits.outputs_text("unknown"));
    }

    #[test]
    fn models_dev_facts_feed_the_wire_and_the_picker() {
        let mut chat = ModelRecord::new("g".into(), "gpt-x");
        chat.npm = Some("@ai-sdk/openai".into());
        chat.output_modalities = vec!["text".into()];
        let mut image = ModelRecord::new("g".into(), "img-x");
        image.output_modalities = vec!["image".into()];
        let mut snapshot = CatalogSnapshot::default();
        snapshot.models.insert("g".into(), vec![chat, image]);
        let traits = CatalogTraits::new(Arc::new(ProviderCatalog::new(snapshot)), "g".into());
        assert_eq!(traits.catalog_wire("gpt-x"), Some(Wire::Responses));
        assert!(traits.outputs_text("gpt-x"));
        assert!(!traits.outputs_text("img-x"));
        assert_eq!(traits.catalog_wire("img-x"), None);
        assert_eq!(traits.thinking("unknown"), Thinking::Unspecified);
    }
}

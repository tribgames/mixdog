//! The model catalog (PW §9, #327).
//!
//! Reads are one `ArcSwap` load of an immutable snapshot; refresh never runs on
//! the read path. The set of sources is built from the *full* provider
//! configuration, secrets included ([`FullProviderConfig`]): a redacted copy
//! is a different type that cannot be turned into sources, so a provider that
//! needs its key to list models can never be built without it.

mod facts;
mod failures;
mod listing;
mod lookup;
mod modelsdev;
mod modelsdev_source;
mod oauth_cache;
mod overlay;
pub mod pricing;
mod readiness;
mod record;
mod rosters;
mod route_meta;
mod sanitize;
mod service;
mod sources;
mod store;
mod traits;

pub use failures::ListingReason;
pub use listing::ListingLookup;
pub use listing::enrich_listed;
pub use listing::keep_native;
pub use listing::restate_row;
pub use lookup::ANTIGRAVITY_FALLBACK;
pub(crate) use lookup::cursor_context_price;
pub use lookup::guess_context_window;
pub use lookup::seed_display_name;
pub use lookup::seed_roster;
pub use modelsdev::ModelsDev;
pub use modelsdev_source::LITELLM_CACHE_FILE;
pub use modelsdev_source::MODELS_DEV_CACHE_FILE;
pub use modelsdev_source::ModelsDevSource;
pub use modelsdev_source::REFRESH_AFTER;
pub use oauth_cache::Cached;
pub use oauth_cache::OauthModelCache;
pub use oauth_cache::Published;
pub use oauth_cache::Refreshed;
pub use oauth_cache::Roster;
pub use oauth_cache::RosterAccounts;
pub use oauth_cache::account_fingerprint;
#[cfg(any(test, feature = "test-support"))]
pub use oauth_cache::keyed_from_shared;
pub use oauth_cache::record_is_fetched_for;
pub use oauth_cache::roster_key;
pub use oauth_cache::saved_rows;
pub use overlay::Overlay;
pub use pricing::CatalogPricing;
pub use pricing::ColdCatalog;
pub use pricing::Media;
pub use pricing::PricedUsage;
pub use pricing::PricingCatalog;
pub use pricing::Reported;
pub use pricing::UsageArgs;
pub use readiness::CATALOG_REFRESH_INTERVAL;
pub use readiness::CacheDrop;
#[cfg(any(test, feature = "test-support"))]
pub use readiness::Point;
pub use readiness::ProviderReadiness;
pub use readiness::is_known_provider;
pub use record::BudgetSpec;
pub use record::Capability;
pub use record::CustomReasoning;
pub use record::MetadataSource;
pub use record::ModelRecord;
pub use record::ParameterOption;
pub use record::ParameterValue;
pub use record::PickerFields;
pub use record::Rates;
pub use record::ReasoningOption;
pub use record::ServiceTier;
pub use record::Thinking;
pub use rosters::CachedWindows;
pub use rosters::Rosters;
pub use route_meta::AdapterRows;
pub use route_meta::CachedModelInfo;
pub use route_meta::ListedRows;
pub use route_meta::RouteProvider;
pub use route_meta::RouteProviders;
pub use route_meta::RowStore;
pub use sanitize::Context as SanitizeContext;
pub use sanitize::sanitize_model_list;
pub use sanitize::stale_months;
pub use service::CatalogService;
pub use service::TablesPass;
pub use sources::FullProviderConfig;
pub use sources::ModelSource;
pub use sources::ProviderEntry;
pub use sources::SourceFactory;
pub use sources::SourceListing;
pub use sources::build_sources;
#[cfg(test)]
pub(crate) use sources::catalog_record;
pub use sources::listed_row_of;
pub use sources::stored_row;
pub use store::Ask;
pub use store::CatalogModels;
pub use store::CatalogSnapshot;
pub use store::LIST_DEADLINE;
pub use store::ProviderCatalog;
pub use store::ProviderModels;
pub use store::ProviderStatus;
pub use store::RETRY_AFTER_MS;
pub use store::REVALIDATE_AFTER_MS;
pub use store::RefreshOutcome;
pub use traits::CatalogTraits;
pub use traits::ModelTraits;
#[cfg(test)]
mod composed_tests;
#[cfg(test)]
mod failures_tests;
#[cfg(test)]
mod projection_tests;

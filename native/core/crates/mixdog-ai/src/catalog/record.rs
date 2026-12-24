use mixdog_protocol::ProviderId;
use serde::Deserialize;
use serde::Serialize;

/// Where a field value came from; a higher layer overrides a lower one.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum MetadataSource {
    #[default]
    Native,
    ModelsDev,
    LiteLlm,
    Override,
}

/// Tri-state capability: unknown is not false. Unknown omits the optional
/// request field and shows "capability unknown" in the picker.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum Capability {
    #[default]
    Unknown,
    Yes,
    No,
}

impl Capability {
    pub fn of(stated: Option<bool>) -> Self {
        match stated {
            Some(true) => Self::Yes,
            Some(false) => Self::No,
            None => Self::Unknown,
        }
    }

    pub fn stated(self) -> Option<bool> {
        match self {
            Self::Yes => Some(true),
            Self::No => Some(false),
            Self::Unknown => None,
        }
    }
}

/// Cost per million tokens; each rate may be absent.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Rates {
    pub input: Option<f64>,
    pub output: Option<f64>,
    pub cache_read: Option<f64>,
    pub cache_write: Option<f64>,
}

/// Documented `thinkingBudget` range of a budget-only model.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BudgetSpec {
    pub name: String,
    pub min: i64,
    pub max: i64,
    pub can_disable: bool,
    /// Effort level → budget.
    pub efforts: Vec<(String, i64)>,
}

/// How a model's thinking is controlled, as its source states it.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum Thinking {
    /// Nothing declared: wire-vocabulary values pass and the server decides.
    #[default]
    Unspecified,
    Levels(Vec<String>),
    Budget(BudgetSpec),
}

pub use mixdog_core_api::domain::provider::CustomReasoning;
pub use mixdog_core_api::domain::provider::ParameterOption;
pub use mixdog_core_api::domain::provider::ParameterValue;
pub use mixdog_core_api::domain::provider::PickerFields;
pub use mixdog_core_api::domain::provider::ReasoningOption;
pub use mixdog_core_api::domain::provider::ServiceTier;
pub use mixdog_core_api::domain::provider::WireIds;

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRecord {
    /// The picker's row fields, as the adapter listed them.
    #[serde(default)]
    pub picker: PickerFields,
    /// Out of the picker; saved routes on it keep resolving.
    #[serde(default)]
    pub hidden: bool,
    /// Upstream metadata reported by the provider's listing (`defaultEffort`);
    /// not used to pick a route's reasoning level (the core defaults to `high`).
    #[serde(default)]
    pub default_effort: Option<String>,
    /// The kind of model the listing states (`chat`, `embedding`, …).
    #[serde(default)]
    pub mode: Option<String>,
    /// When the provider created the model (epoch seconds, as listed).
    #[serde(default)]
    pub created: Option<i64>,
    /// The model a routing alias resolves to.
    #[serde(default)]
    pub alias_target: Option<String>,
    /// The wire id(s) the picker id is sent under.
    #[serde(default)]
    pub wire: Option<WireIds>,
    /// The listing row's `name` (the fallback label); `display_name` carries
    /// the label itself.
    #[serde(default)]
    pub name: Option<String>,
    /// A custom provider's own name for itself.
    #[serde(default)]
    pub provider_name: Option<String>,
    /// A custom model the user added by hand.
    #[serde(default)]
    pub manual: bool,
    /// A custom provider's effective row (`effectiveCustomModelRows`), which always states `contextWindow`,
    /// `hidden` and `manual`, false included.
    #[serde(default)]
    pub effective: bool,
    /// The provider catalog's word on a mid-conversation effort change.
    #[serde(default)]
    pub supports_reasoning_effort_updates: Option<bool>,
    /// The provider catalog's word on reasoning summaries (`supportsReasoningSummaries`).
    #[serde(default)]
    pub supports_reasoning_summaries: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persistent_turn_budget: Option<crate::providers::openai::config::CodexPersistent>,
    /// `thinkingTypes.adaptive` the listed row declares.
    #[serde(default)]
    pub thinking_adaptive: Option<bool>,
    /// `thinkingTypes.enabled` the listed row declares.
    #[serde(default)]
    pub thinking_enabled: Option<bool>,
    /// The provider states the row's effort ladder, possibly empty: its listing does (`Array.isArray(reasoningOptions)`),
    /// or the catalog's entry for the provider declares it. A client default or a serving vendor's lent ladder is only
    /// offered, never stated.
    #[serde(default)]
    pub efforts_stated: bool,
    /// The body field the model's thinking is returned and replayed under.
    #[serde(default)]
    pub reasoning_content_field: Option<String>,
    #[serde(default)]
    pub prompt_caching: Capability,
    /// Wire family the source assigns (for example `gemini`, `claude`).
    #[serde(default)]
    pub family: Option<String>,
    #[serde(default)]
    pub thinking: Thinking,
    /// The models.dev SDK package (`npm`) serving the model; names its wire.
    #[serde(default)]
    pub npm: Option<String>,
    /// Output modalities as the source states them (`text`, `image`, ...).
    /// Empty means not stated, which is not "no text".
    #[serde(default)]
    pub output_modalities: Vec<String>,
    pub id: String,
    pub provider: ProviderId,
    pub display_name: Option<String>,
    pub context_window: Option<u64>,
    /// The largest window the listing states for the model.
    #[serde(default)]
    pub max_context_window: Option<u64>,
    /// What a managed local runtime has allocated; bounds a selected window.
    #[serde(default)]
    pub runtime_context_window: Option<u64>,
    pub output_tokens: Option<u64>,
    pub rates: Rates,
    pub vision: Capability,
    /// Whether the model reads audio and video files; a record saved before these were kept is unknown.
    #[serde(default)]
    pub audio: Capability,
    #[serde(default)]
    pub video: Capability,
    pub function_calling: Capability,
    pub reasoning: Capability,
    pub fast_mode: Capability,
    /// Effort levels the model accepts, as the source states them.
    pub reasoning_efforts: Vec<String>,
    /// Source of the limits and rates.
    pub source: MetadataSource,
}

impl ModelRecord {
    pub fn new(provider: ProviderId, id: impl Into<String>) -> Self {
        Self {
            picker: PickerFields::default(),
            hidden: false,
            default_effort: None,
            mode: None,
            created: None,
            alias_target: None,
            wire: None,
            name: None,
            provider_name: None,
            manual: false,
            effective: false,
            supports_reasoning_effort_updates: None,
            supports_reasoning_summaries: None,
            persistent_turn_budget: None,
            thinking_adaptive: None,
            thinking_enabled: None,
            efforts_stated: false,
            reasoning_content_field: None,
            prompt_caching: Capability::Unknown,
            family: None,
            thinking: Thinking::Unspecified,
            npm: None,
            output_modalities: Vec::new(),
            id: id.into(),
            provider,
            display_name: None,
            context_window: None,
            max_context_window: None,
            runtime_context_window: None,
            output_tokens: None,
            rates: Rates::default(),
            vision: Capability::Unknown,
            audio: Capability::Unknown,
            video: Capability::Unknown,
            function_calling: Capability::Unknown,
            reasoning: Capability::Unknown,
            fast_mode: Capability::Unknown,
            reasoning_efforts: Vec::new(),
            source: MetadataSource::Native,
        }
    }
}

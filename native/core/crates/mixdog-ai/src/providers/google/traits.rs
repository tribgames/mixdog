use std::sync::LazyLock;

use mixdog_js::JsRegex;

/// `GEMINI_FAMILY`.
static GEMINI_FAMILY: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"(?:^|/)gemini-", "i"));

/// Documented `thinkingBudget` range of a budget-only model.
#[derive(Clone, Debug, PartialEq)]
pub struct BudgetSpec {
    pub name: String,
    pub min: i64,
    pub max: i64,
    pub can_disable: bool,
    /// Effort level → budget.
    pub efforts: Vec<(String, i64)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ThinkingControl {
    /// The catalog declares nothing: values of the wire vocabulary pass and
    /// the server decides.
    Unspecified,
    /// `thinkingLevel` values the model accepts.
    Levels(Vec<String>),
    /// `thinkingBudget` only (no `thinkingLevel`).
    Budget(BudgetSpec),
}

/// An id in the Gemini wire family (`gemini-4-argon`, `models/gemini-3.1-pro`, `google/gemini-3-pro`); names the family, never a generation.
pub fn is_gemini_family_model(model: &str) -> bool {
    GEMINI_FAMILY.is_match(model)
}

pub trait ModelTraits: Send + Sync {
    /// The Gemini wire family. An Antigravity gateway also serves other
    /// families, which reject the Gemini-only request fields.
    fn is_gemini_family(&self, model: &str) -> bool;
    fn thinking(&self, model: &str) -> ThinkingControl;
}

/// The wire id of a bare model (`/^models\//i` removed).
fn bare(model: &str) -> &str {
    match model.get(..7) {
        Some(head) if head.eq_ignore_ascii_case("models/") => &model[7..],
        _ => model,
    }
}

/// Whether `model` is a Gemini 2.5 budget-only model (`thinkingBudget` only, no `thinkingLevel`).
pub fn is_budget_only_model(model: &str) -> bool {
    budget_spec(model).is_some()
}

/// `budgetSpec`: Gemini 2.5 models take `thinkingBudget` only (`thinkingLevel` is unsupported).
/// Documented ranges: 2.5 Pro 128-32768 (cannot disable), 2.5 Flash 0-24576, 2.5 Flash-Lite
/// 0 or 512-24576; -1 is dynamic thinking for all of them.
fn budget_spec(model: &str) -> Option<BudgetSpec> {
    let id = bare(model).to_lowercase();
    let tail = id.strip_prefix("gemini-2.5")?;
    if !(tail.is_empty() || tail.starts_with('-')) {
        return None;
    }
    let spec = |name: &str, min, max, can_disable, efforts: [i64; 4]| BudgetSpec {
        name: name.to_owned(),
        min,
        max,
        can_disable,
        efforts: ["minimal", "low", "medium", "high"].iter().map(|l| (*l).to_owned()).zip(efforts).collect(),
    };
    Some(if id.starts_with("gemini-2.5-pro") {
        spec("Gemini 2.5 Pro", 128, 32768, false, [128, 1024, 8192, 32768])
    } else if id.starts_with("gemini-2.5-flash-lite") {
        spec("Gemini 2.5 Flash-Lite", 512, 24576, true, [512, 1024, 8192, 24576])
    } else {
        spec("Gemini 2.5 Flash", 0, 24576, true, [0, 1024, 8192, 24576])
    })
}

/// The traits of the requests one provider sends: a model's thinking levels are the ladder that provider states for it,
/// as its picker offers it, read from the first of its catalogs that states one; a ladder the picker only suggests checks
/// nothing.
pub struct CatalogGoogleTraits(pub Vec<std::sync::Arc<dyn crate::catalog::ModelTraits>>);

/// The traits `provider`'s Gemini-wire requests are checked against, over its own catalog's (`catalog`): Vertex AI's table
/// rows keep its documented table.
pub fn provider_traits(provider: &str, catalog: std::sync::Arc<dyn crate::catalog::ModelTraits>) -> CatalogGoogleTraits {
    let catalog: std::sync::Arc<dyn crate::catalog::ModelTraits> =
        if provider == "vertex-ai" { std::sync::Arc::new(super::models::VertexLadders(catalog)) } else { catalog };
    CatalogGoogleTraits(vec![catalog])
}

impl ModelTraits for CatalogGoogleTraits {
    fn is_gemini_family(&self, model: &str) -> bool {
        is_gemini_family_model(model)
    }

    fn thinking(&self, model: &str) -> ThinkingControl {
        use crate::catalog::Thinking;
        if let Some(spec) = budget_spec(model) {
            return ThinkingControl::Budget(spec);
        }
        match self.0.iter().map(|t| t.thinking(bare(model))).find(|t| matches!(t, Thinking::Levels(_))) {
            Some(Thinking::Levels(levels)) => ThinkingControl::Levels(levels),
            _ => ThinkingControl::Unspecified,
        }
    }
}

#[cfg(test)]
mod tests {}

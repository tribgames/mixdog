//! The session's usage totals: Node's `stats` (`state.stats` of the session store), folded from the same `onUsageDelta`
//! event `thread/tokenUsage/updated` carries, so the figures are computed once. Three Node folds meet here:
//! `applyUsageDelta` (`ui/session-stats.mjs`: the running totals and the latest call), `foldUsageReadout`
//! (`runtime/shared/usage-readout-totals.mjs`: the cache and speed totals behind the composer readout) and
//! `contextMeasurementStats` (`runtime/shared/context-measurement.mjs`: the last measured prompt).

use mixdog_core_api::ids::TurnId;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

/// `num(v)` of `ui/session-stats.mjs`: `Number(v)` when finite, else 0. A numeric string, a fraction and a
/// negative delta count as they do there.
fn num(usage: &Value, key: &str) -> f64 {
    let n = mixdog_js::to_number_of(usage.get(key));
    if n.is_finite() { n } else { 0.0 }
}

/// `num(v)` of `runtime/shared/usage-readout-totals.mjs`: the same, positive values only.
fn positive(usage: &Value, key: &str) -> f64 {
    num(usage, key).max(0.0)
}

/// A count as the JSON number `JSON.stringify` makes of it.
fn number(value: f64) -> Value {
    mixdog_js::json_number(value)
}

/// `foldUsageReadout`'s totals record.
#[derive(Clone, Debug, Default, PartialEq)]
struct Readout {
    input: f64,
    cache_read: f64,
    cache_write: f64,
    output: f64,
    request_output_tokens: f64,
    request_ms: f64,
    /// The timed output over its generation time (the wait for the first token left out, `generationMs` of a call, its
    /// request time where it states none): the readout's speed. A record saved before these sums starts them from its
    /// request sums.
    generation_output_tokens: f64,
    generation_ms: f64,
    /// A record saved before the output sum existed has none to extend: it stays without (`Number.isFinite(base.output)`).
    output_known: bool,
    /// `speedOutputTokens` / `speedMs` of a record saved before the request-timed definition, kept as they are.
    legacy_speed: Option<(Value, Value)>,
}

impl Readout {
    fn fresh() -> Self {
        Self { output_known: true, ..Default::default() }
    }

    /// The totals the session record holds (`session.usageReadout`), which survive a restart.
    fn stored(record: &Value) -> Option<Self> {
        let record = record.as_object()?;
        let field = |key: &str| record.get(key).map_or(0.0, |value| positive(&json!({ key: value }), key));
        let output = record.get("output").and_then(Value::as_f64).filter(|n| n.is_finite());
        let (generation_tokens_key, generation_ms_key) = mixdog_agent::compact::pressure::readout_speed_keys(record);
        Some(Self {
            input: field("input"),
            cache_read: field("cacheRead"),
            cache_write: field("cacheWrite"),
            output: output.unwrap_or(0.0),
            request_output_tokens: field("requestOutputTokens"),
            request_ms: field("requestMs"),
            generation_output_tokens: field(generation_tokens_key),
            generation_ms: field(generation_ms_key),
            output_known: output.is_some(),
            legacy_speed: record.get("speedOutputTokens").zip(record.get("speedMs")).map(|(tokens, ms)| (tokens.clone(), ms.clone())),
        })
    }
}

/// What the last model call measured of the prompt.
#[derive(Clone, Debug, Default, PartialEq)]
enum Measurement {
    /// No measurement yet, or one that no longer stands.
    #[default]
    Pending,
    /// The call reported no usage.
    Unavailable(i64),
    /// The prompt tokens of the last API request and when they were read.
    Known(f64, i64),
    /// Only the reporting run can carry this reading across its tool handoffs.
    Occupancy { turn: TurnId, tokens: u64, at: i64 },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct SessionStats {
    input: f64,
    output: f64,
    cached: f64,
    cache_write: f64,
    prompt: f64,
    latest_input: f64,
    latest_output: f64,
    latest_cached: f64,
    latest_cache_write: f64,
    latest_prompt: f64,
    cost_usd: f64,
    measurement: Measurement,
    readout: Option<Readout>,
    /// Whether this session folded a model call of its own since it was opened.
    folded: bool,
}

impl SessionStats {
    /// The stats of a session as it is opened: the readout totals its record holds (`usageReadout` of the header), nothing else yet.
    pub(crate) fn opened(stored_readout: Option<&Value>) -> Self {
        Self { readout: stored_readout.and_then(Readout::stored), ..Default::default() }
    }

    /// One model call's usage event (`usage_delta`).
    pub(crate) fn fold(&mut self, usage: &Value) {
        let known = self.fold_counts(usage);
        let at = usage.get("ts").and_then(Value::as_i64).unwrap_or(0);
        let measured = positive(usage, "contextPromptTokens");
        self.measurement = if !known {
            Measurement::Unavailable(at)
        } else if measured > 0.0 {
            Measurement::Known(measured, at)
        } else {
            Measurement::Pending
        };
    }

    pub(crate) fn has_live_occupancy(&self, turn: &TurnId, tokens: u64) -> bool {
        tokens > 0 && matches!(&self.measurement, Measurement::Occupancy { turn: owner, tokens: used, .. } if owner == turn && *used == tokens)
    }

    pub(crate) fn fold_counts(&mut self, usage: &Value) -> bool {
        let (input, output) = (num(usage, "deltaInput"), num(usage, "deltaOutput"));
        let (cached, cache_write, prompt) = (num(usage, "deltaCachedRead"), num(usage, "deltaCacheWrite"), num(usage, "deltaPrompt"));
        self.input += input;
        self.output += output;
        self.cached += cached;
        self.cache_write += cache_write;
        self.prompt += prompt;
        self.latest_input = input;
        self.latest_output = output;
        self.latest_cached = cached;
        self.latest_cache_write = cache_write;
        self.latest_prompt = prompt;
        self.cost_usd += num(usage, "costUsd");
        self.folded = true;
        self.fold_readout(usage)
    }

    /// A model call's share of the readout totals alone (`foldUsageReadout`): a compaction's summary call counts there, as the
    /// session record's totals and the usage ledger count it, and leaves the latest call's figures to the conversation's calls.
    /// Returns whether the call's prompt was measured.
    pub(crate) fn fold_readout(&mut self, usage: &Value) -> bool {
        let known = usage.get("promptKnown") != Some(&Value::Bool(false));
        let mut readout = self.readout.take().unwrap_or_else(Readout::fresh);
        if known {
            let (cached, cache_write) = (positive(usage, "deltaCachedRead"), positive(usage, "deltaCacheWrite"));
            let prompt = positive(usage, "deltaPrompt");
            let whole = if prompt > 0.0 { prompt } else { positive(usage, "deltaInput") + cached + cache_write };
            readout.input += (whole - cached - cache_write).max(0.0);
            readout.cache_read += cached;
            readout.cache_write += cache_write;
        }
        let output = positive(usage, "deltaOutput");
        if readout.output_known {
            readout.output += output;
        }
        let request_ms = positive(usage, "requestMs");
        if request_ms > 0.0 && output > 0.0 {
            readout.request_output_tokens += output;
            readout.request_ms += request_ms;
            let generation_ms = positive(usage, "generationMs");
            readout.generation_output_tokens += output;
            readout.generation_ms += if generation_ms > 0.0 { generation_ms } else { request_ms };
        }
        self.readout = Some(readout);
        known
    }

    /// A reading of the context taken between model calls (an agent's report): the context's reading only, every usage figure
    /// stays as it was.
    pub(crate) fn measured(&mut self, turn: TurnId, tokens: u64, at: i64) {
        self.measurement = Measurement::Occupancy { turn, tokens, at };
        self.folded = true;
    }

    /// The reading the context status's `measurement` states (known, unavailable or pending), which is
    /// the session's reading until it folds a model call of its own; after that the live reading stands. Returns whether the
    /// stats changed.
    pub(crate) fn restore_measurement(&mut self, measurement: &Value) -> bool {
        if self.folded {
            return false;
        }
        let at = measurement.get("updatedAt").and_then(Value::as_i64).unwrap_or(0);
        let restored = match measurement.get("source").and_then(Value::as_str) {
            Some("last_api_request") => match measurement.get("tokens").and_then(Value::as_f64) {
                Some(tokens) if tokens > 0.0 => Measurement::Known(tokens, at),
                _ => Measurement::Pending,
            },
            Some("unavailable") => Measurement::Unavailable(at),
            Some("pending") => Measurement::Pending,
            _ => return false,
        };
        let changed = self.measurement != restored;
        self.measurement = restored;
        changed
    }

    /// A compaction changed the context: the last request's reading no longer measures it, so the reading is pending until the
    /// next call measures the compacted context (a compaction after the reading). Returns whether the
    /// stats changed.
    pub(crate) fn compacted(&mut self) -> bool {
        let changed = self.measurement != Measurement::Pending;
        self.measurement = Measurement::Pending;
        changed
    }

    /// The running input and output token totals (`stats.inputTokens`, `stats.outputTokens`).
    /// The spinner counts whole non-negative tokens, so a fraction or a net negative total reads as its floor or 0.
    pub(crate) fn tokens(&self) -> (u64, u64) {
        (self.input.max(0.0) as u64, self.output.max(0.0) as u64)
    }

    /// The readout's speed sums: the timed output and its generation time (`generationOutputTokens`, `generationMs`).
    pub(crate) fn speed_sums(&self) -> (f64, f64) {
        self.readout.as_ref().map_or((0.0, 0.0), |readout| (readout.generation_output_tokens, readout.generation_ms))
    }

    /// `state.stats` as the session publishes it, with the closed turns counted by the session (`stats.turns`).
    pub(crate) fn json(&self, turns: usize) -> Value {
        let mut stats = Map::new();
        for (key, value) in [
            ("inputTokens", self.input),
            ("outputTokens", self.output),
            ("cachedTokens", self.cached),
            ("cacheWriteTokens", self.cache_write),
            ("promptTokens", self.prompt),
            ("latestInputTokens", self.latest_input),
            ("latestOutputTokens", self.latest_output),
            ("latestCachedTokens", self.latest_cached),
            ("latestCacheWriteTokens", self.latest_cache_write),
            ("latestPromptTokens", self.latest_prompt),
        ] {
            stats.insert(key.into(), number(value));
        }
        stats.insert("costUsd".into(), number(self.cost_usd));
        stats.insert("turns".into(), json!(turns));
        let (tokens, source, at) = match self.measurement {
            Measurement::Known(tokens, at) => (number(tokens), "last_api_request", json!(at)),
            Measurement::Occupancy { tokens, at, .. } => (number(tokens as f64), "last_api_request", json!(at)),
            Measurement::Unavailable(at) => (Value::Null, "unavailable", json!(at)),
            Measurement::Pending => (Value::Null, "pending", Value::Null),
        };
        stats.insert("currentContextTokens".into(), tokens);
        stats.insert("currentEstimatedContextTokens".into(), json!(0));
        stats.insert("currentContextSource".into(), json!(source));
        stats.insert("currentContextUpdatedAt".into(), at);
        stats.insert(
            "usageReadout".into(),
            self.readout.as_ref().map_or(Value::Null, |readout| {
                let mut totals = Map::new();
                totals.insert("input".into(), number(readout.input));
                totals.insert("cacheRead".into(), number(readout.cache_read));
                totals.insert("cacheWrite".into(), number(readout.cache_write));
                if readout.output_known {
                    totals.insert("output".into(), number(readout.output));
                }
                totals.insert("requestOutputTokens".into(), number(readout.request_output_tokens));
                totals.insert("requestMs".into(), number(readout.request_ms));
                totals.insert("generationOutputTokens".into(), number(readout.generation_output_tokens));
                totals.insert("generationMs".into(), number(readout.generation_ms));
                if let Some((tokens, ms)) = &readout.legacy_speed {
                    totals.insert("speedOutputTokens".into(), tokens.clone());
                    totals.insert("speedMs".into(), ms.clone());
                }
                Value::Object(totals)
            }),
        );
        Value::Object(stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The totals of two calls equal what Node's recorded `read` scenario held after its two model calls
    /// (`real-turn-harness` `session-state.node.json`: stats).
    #[test]
    fn two_calls_fold_as_nodes_recorded_stats() {
        let call = json!({
            "deltaInput": 1200, "deltaOutput": 24, "deltaCachedRead": 0, "deltaCacheWrite": 0, "deltaPrompt": 1200,
            "promptKnown": true, "contextPromptTokens": 1200, "requestMs": 27, "ts": 5000,
        });
        let mut stats = SessionStats::default();
        stats.fold(&call);
        stats.fold(&call);
        assert_eq!(
            stats.json(1),
            json!({
                "inputTokens": 2400, "outputTokens": 48, "cachedTokens": 0, "cacheWriteTokens": 0, "promptTokens": 2400,
                "latestInputTokens": 1200, "latestOutputTokens": 24, "latestCachedTokens": 0, "latestCacheWriteTokens": 0,
                "latestPromptTokens": 1200, "costUsd": 0, "turns": 1,
                "currentContextTokens": 1200, "currentEstimatedContextTokens": 0, "currentContextSource": "last_api_request",
                "currentContextUpdatedAt": 5000,
                "usageReadout": {
                    "input": 2400, "cacheRead": 0, "cacheWrite": 0, "output": 48, "requestOutputTokens": 48, "requestMs": 54,
                    "generationOutputTokens": 48, "generationMs": 54,
                },
            })
        );
    }

    #[test]
    fn a_session_before_any_call_reads_pending_and_zero() {
        let stats = SessionStats::default().json(0);
        assert_eq!(stats["currentContextSource"], "pending");
        assert_eq!(stats["currentContextTokens"], Value::Null);
        assert_eq!(stats["usageReadout"], Value::Null);
        assert_eq!(stats["inputTokens"], 0);
    }

    /// A session opened again shows the totals its record holds and extends them with its next call, as Node's
    /// `session.usageReadout` survives a restart (`store-usage-readout.test.mjs`). A record saved before the generation sums
    /// reads its request sums as them.
    #[test]
    fn a_reopened_session_keeps_its_recorded_totals_and_extends_them() {
        let stored = json!({ "input": 1200, "cacheRead": 98000, "cacheWrite": 800, "output": 4000, "requestOutputTokens": 4000, "requestMs": 50000 });
        let mut stats = SessionStats::opened(Some(&stored));
        let mut seeded = stored.clone();
        seeded["generationOutputTokens"] = json!(4000);
        seeded["generationMs"] = json!(50000);
        assert_eq!(stats.json(0)["usageReadout"], seeded);
        assert_eq!(stats.json(0)["currentContextSource"], "pending");
        stats.fold(&json!({ "deltaInput": 100, "deltaOutput": 10, "deltaCachedRead": 900, "deltaPrompt": 1000, "requestMs": 100, "generationMs": 40 }));
        assert_eq!(
            stats.json(0)["usageReadout"],
            json!({
                "input": 1300, "cacheRead": 98900, "cacheWrite": 800, "output": 4010, "requestOutputTokens": 4010, "requestMs": 50100,
                "generationOutputTokens": 4010, "generationMs": 50040,
            })
        );
        assert_eq!(SessionStats::opened(None).json(0)["usageReadout"], Value::Null);
    }

    /// A record a build without the per-call check wrote sums each burst's output over the few milliseconds its body took to
    /// read (86 tokens over 5 ms): its generation sums read faster than any model decodes, so its speed goes on from its
    /// request sums over the same calls, in the published stats and the stored record alike.
    #[test]
    fn a_stored_generation_sum_faster_than_decoding_goes_on_from_the_request_sums() {
        let stored = json!({
            "input": 671, "cacheRead": 7936, "cacheWrite": 0, "output": 86, "requestOutputTokens": 86, "requestMs": 7147,
            "generationOutputTokens": 86, "generationMs": 5,
        });
        let mut stats = SessionStats::opened(Some(&stored));
        assert_eq!(stats.speed_sums(), (86.0, 7147.0));
        let call = json!({ "deltaInput": 1000, "deltaOutput": 120, "deltaPrompt": 1000, "requestMs": 5000, "generationMs": 2000, "ts": 5 });
        stats.fold(&call);
        assert_eq!(stats.speed_sums(), (206.0, 9147.0));
        let recorded = mixdog_agent::compact::pressure::fold_usage_readout(Some(&stored), &call, call.get("requestMs"));
        assert_eq!(recorded, stats.json(1)["usageReadout"], "the stored record and the published stats agree");
    }

    /// The speed leaves out each call's wait for its first token: two calls that each waited 3 s and then streamed 120 tokens
    /// in 2 s read 60 tok/s over generation time, not 24 over request time, so the figure after a turn is the one shown
    /// during it. The record the session keeps holds the same sums.
    #[test]
    fn the_speed_is_read_over_generation_time_without_the_first_token_wait() {
        let call = json!({ "deltaInput": 1000, "deltaOutput": 120, "deltaPrompt": 1000, "requestMs": 5000, "generationMs": 2000, "ts": 5 });
        let mut stats = SessionStats::default();
        stats.fold(&call);
        stats.fold(&call);
        let readout = stats.json(1)["usageReadout"].clone();
        let speed = |readout: &Value| readout["generationOutputTokens"].as_f64().unwrap() * 1000.0 / readout["generationMs"].as_f64().unwrap();
        assert_eq!(speed(&readout), 60.0);
        let recorded = mixdog_agent::compact::pressure::fold_usage_readout(None, &call, call.get("requestMs"));
        let recorded = mixdog_agent::compact::pressure::fold_usage_readout(Some(&recorded), &call, call.get("requestMs"));
        assert_eq!(recorded, readout, "the stored record and the published stats agree");
    }

    /// An agent's report of its context between model calls moves the context's reading and nothing else: the totals and
    /// the latest call's figures stay as the last call left them.
    #[test]
    fn a_context_reading_between_calls_leaves_every_usage_figure_as_it_was() {
        let mut stats = SessionStats::default();
        stats.fold(
            &json!({ "deltaInput": 1200, "deltaOutput": 24, "deltaPrompt": 1200, "contextPromptTokens": 1200, "requestMs": 27, "ts": 5000, "costUsd": 0.5 }),
        );
        let before = stats.json(1);
        stats.measured(TurnId::from("t1"), 9000, 6000);
        let after = stats.json(1);
        assert_eq!((after["currentContextTokens"].clone(), after["currentContextUpdatedAt"].clone()), (json!(9000), json!(6000)));
        let (mut a, mut b) = (after.as_object().unwrap().clone(), before.as_object().unwrap().clone());
        for key in ["currentContextTokens", "currentContextUpdatedAt"] {
            a.remove(key);
            b.remove(key);
        }
        assert_eq!(a, b);
        assert_eq!(after["latestInputTokens"], json!(1200));
    }

    /// A compaction's summary call joins the readout's totals and speed with its request time, as the session record and the
    /// usage ledger count it, and leaves the conversation's latest call and context reading alone.
    #[test]
    fn a_compaction_summary_counts_in_the_readout_with_its_request_time() {
        let mut stats = SessionStats::default();
        stats.fold(&json!({ "deltaInput": 1000, "deltaOutput": 100, "deltaPrompt": 1000, "contextPromptTokens": 1000, "requestMs": 1000, "ts": 5 }));
        let summary = super::super::live_rows::compact_usage_delta(
            "s",
            &super::super::run::CompactUsageReport {
                iteration: 2,
                usage: mixdog_core_api::domain::provider::Usage { input_tokens: 400, output_tokens: 300, ..Default::default() },
                reasoning_tokens: None,
                reasoning_tokens_complete: false,
                input_excludes_cache: false,
                request_ms: 2000,
            },
            6,
        );
        stats.fold_readout(&summary);
        let json = stats.json(1);
        assert_eq!(
            json["usageReadout"],
            json!({
                "input": 1400, "cacheRead": 0, "cacheWrite": 0, "output": 400, "requestOutputTokens": 400, "requestMs": 3000,
                "generationOutputTokens": 400, "generationMs": 3000,
            })
        );
        assert_eq!((json["latestOutputTokens"].clone(), json["currentContextTokens"].clone()), (json!(100), json!(1000)));
    }

    /// `num()` is `Number(v)` with a finite check: a numeric string, a fraction and a negative delta are
    /// added; a non-numeric value, `NaN` and a non-finite cost count 0.
    #[test]
    fn deltas_count_as_nodes_num_does() {
        let mut stats = SessionStats::default();
        stats.fold(&json!({ "deltaInput": "12", "deltaOutput": 2.5, "deltaCachedRead": -3, "deltaPrompt": "x", "costUsd": "0.25" }));
        stats.fold(&json!({ "deltaInput": 8, "costUsd": "oops" }));
        let json = stats.json(2);
        assert_eq!((json["inputTokens"].clone(), json["outputTokens"].clone()), (json!(20), json!(2.5)));
        assert_eq!((json["cachedTokens"].clone(), json["promptTokens"].clone(), json["costUsd"].clone()), (json!(-3), json!(0), json!(0.25)));
        assert_eq!((json["latestInputTokens"].clone(), json["latestOutputTokens"].clone()), (json!(8), json!(0)));
    }
}

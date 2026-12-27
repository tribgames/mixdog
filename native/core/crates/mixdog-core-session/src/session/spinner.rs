//! The running turn's spinner as Node's TUI store sets it when a turn begins (`turn.mjs` `runTurn`: `busy: true` and a spinner
//! whose verb is `pickVerb(turn.index)`, `labels.mjs:7-9`, over the shared pool, `spinner-verbs.mjs`; `turn.index` is the
//! session's completed turns, `beginTurn`'s `getState().stats.turns`).

use serde_json::Value;
use serde_json::json;

/// `spinner-verbs.mjs` `SPINNER_VERBS`, in order.
const SPINNER_VERBS: [&str; 187] = [
    "Accomplishing",
    "Actioning",
    "Actualizing",
    "Architecting",
    "Baking",
    "Beaming",
    "Beboppin'",
    "Befuddling",
    "Billowing",
    "Blanching",
    "Bloviating",
    "Boogieing",
    "Boondoggling",
    "Booping",
    "Bootstrapping",
    "Brewing",
    "Bunning",
    "Burrowing",
    "Calculating",
    "Canoodling",
    "Caramelizing",
    "Cascading",
    "Catapulting",
    "Cerebrating",
    "Channeling",
    "Channelling",
    "Choreographing",
    "Churning",
    "Clauding",
    "Coalescing",
    "Cogitating",
    "Combobulating",
    "Composing",
    "Computing",
    "Concocting",
    "Considering",
    "Contemplating",
    "Cooking",
    "Crafting",
    "Creating",
    "Crunching",
    "Crystallizing",
    "Cultivating",
    "Deciphering",
    "Deliberating",
    "Determining",
    "Dilly-dallying",
    "Discombobulating",
    "Doing",
    "Doodling",
    "Drizzling",
    "Ebbing",
    "Effecting",
    "Elucidating",
    "Embellishing",
    "Enchanting",
    "Envisioning",
    "Evaporating",
    "Fermenting",
    "Fiddle-faddling",
    "Finagling",
    "Flambéing",
    "Flibbertigibbeting",
    "Flowing",
    "Flummoxing",
    "Fluttering",
    "Forging",
    "Forming",
    "Frolicking",
    "Frosting",
    "Gallivanting",
    "Galloping",
    "Garnishing",
    "Generating",
    "Gesticulating",
    "Germinating",
    "Gitifying",
    "Grooving",
    "Gusting",
    "Harmonizing",
    "Hashing",
    "Hatching",
    "Herding",
    "Honking",
    "Hullaballooing",
    "Hyperspacing",
    "Ideating",
    "Imagining",
    "Improvising",
    "Incubating",
    "Inferring",
    "Infusing",
    "Ionizing",
    "Jitterbugging",
    "Julienning",
    "Kneading",
    "Leavening",
    "Levitating",
    "Lollygagging",
    "Manifesting",
    "Marinating",
    "Meandering",
    "Metamorphosing",
    "Misting",
    "Moonwalking",
    "Moseying",
    "Mulling",
    "Mustering",
    "Musing",
    "Nebulizing",
    "Nesting",
    "Newspapering",
    "Noodling",
    "Nucleating",
    "Orbiting",
    "Orchestrating",
    "Osmosing",
    "Perambulating",
    "Percolating",
    "Perusing",
    "Philosophising",
    "Photosynthesizing",
    "Pollinating",
    "Pondering",
    "Pontificating",
    "Pouncing",
    "Precipitating",
    "Prestidigitating",
    "Processing",
    "Proofing",
    "Propagating",
    "Puttering",
    "Puzzling",
    "Quantumizing",
    "Razzle-dazzling",
    "Razzmatazzing",
    "Recombobulating",
    "Reticulating",
    "Roosting",
    "Ruminating",
    "Sautéing",
    "Scampering",
    "Schlepping",
    "Scurrying",
    "Seasoning",
    "Shenaniganing",
    "Shimmying",
    "Simmering",
    "Skedaddling",
    "Sketching",
    "Slithering",
    "Smooshing",
    "Sock-hopping",
    "Spelunking",
    "Spinning",
    "Sprouting",
    "Stewing",
    "Sublimating",
    "Swirling",
    "Swooping",
    "Symbioting",
    "Synthesizing",
    "Tempering",
    "Thinking",
    "Thundering",
    "Tinkering",
    "Tomfoolering",
    "Topsy-turvying",
    "Transfiguring",
    "Transmuting",
    "Twisting",
    "Undulating",
    "Unfurling",
    "Unravelling",
    "Vibing",
    "Waddling",
    "Wandering",
    "Warping",
    "Whatchamacalliting",
    "Whirlpooling",
    "Whirring",
    "Whisking",
    "Wibbling",
    "Working",
    "Wrangling",
    "Zesting",
    "Zigzagging",
];

/// `labels.mjs` `pickVerb(turn)`.
pub(crate) fn pick_verb(turn: u64) -> &'static str {
    SPINNER_VERBS[((turn * 7 + 3) % SPINNER_VERBS.len() as u64) as usize]
}

/// The spinner `runTurn` sets as the turn begins: requesting, nothing received yet.
pub(crate) fn started(turn: u64, started_at: i64) -> Value {
    json!({
        "active": true,
        "verb": pick_verb(turn),
        "startedAt": started_at,
        "responseLength": 0,
        "inputTokens": 0,
        "outputTokens": 0,
        "mode": "requesting",
    })
}

/// The key of the running turn's spinner for the time its closed waits on the person (an approval, a question it asked) took,
/// which its elapsed time leaves out.
pub(crate) const PAUSED_MS: &str = "pausedMs";
/// The key of the running turn's spinner for when the wait on the person that is open now began (0: none is).
pub(crate) const PAUSED_SINCE: &str = "pausedSince";

/// A run's waits on the person: the closed ones' total, and when the open one began.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Paused {
    pub total: i64,
    pub since: Option<i64>,
}

impl Paused {
    /// The open wait closes at `at`, into the total.
    pub(crate) fn close(&mut self, at: i64) {
        self.total += self.since.take().map_or(0, |since| (at - since).max(0));
    }
}

/// Wall-clock milliseconds on the core's clock, the one `retryAt` is stamped on.
pub(crate) fn core_now_ms() -> i64 {
    super::Clock::now_ms(&super::SystemClock)
}

/// The wait left until `retry_at` (the core's clock), never below 0; 0 when the retry names no deadline.
fn remaining_ms(retry_at: i64, now_ms: i64) -> i64 {
    if retry_at > 0 { (retry_at - now_ms).max(0) } else { 0 }
}

/// Optional structured fields carried by a provider retry stage beside `retryAt` and `retryInMs`.
const RETRY_STAGE_KEYS: [&str; 4] = ["reasonClass", "attempt", "max", "waitMs"];

/// What a run stage sets on the retained spinner (`applyStageChange`, `turn-stream.mjs`), as the fields `patch_spinner` merges: the
/// mode, the verb, the retry's identity (`retryAt`, the core's clock) with the wait left at `now_ms` (`retryInMs`), and the
/// structured retry stage fields (`reasonClass`, `attempt`, `max`, `waitMs`) when present. `None` when no spinner is shown (a stage
/// delivered after the turn ended never brings it back), when the mode is already shown, or for a stage the run's own phases carry
/// (streaming, tool use, approval). A stage ends on the next phase that sets the mode; the retry fields end with `reconnecting`
/// ([`end_retry`]).
pub(crate) fn stage_fields(spinner: Option<&Value>, stage: &str, detail: Option<&Value>, now_ms: i64) -> Option<Vec<(&'static str, Value)>> {
    let spinner = spinner?;
    let mode = match stage {
        "reconnecting" => {
            // A retry the provider's ladder names carries its deadline and structured stage fields; an account switch carries only its text.
            let retry_at = detail.and_then(|detail| detail.get("retryAt")).and_then(Value::as_i64).unwrap_or(0).max(0);
            let message =
                detail.and_then(|detail| detail.get("message")).and_then(Value::as_str).filter(|message| !message.is_empty()).unwrap_or("Reconnecting");
            let mut fields = vec![
                ("mode", json!("reconnecting")),
                ("verb", json!(message)),
                ("retryAt", json!(retry_at)),
                ("retryInMs", json!(remaining_ms(retry_at, now_ms))),
            ];
            let attempt = detail.and_then(|detail| detail.get("attempt")).and_then(Value::as_u64).filter(|n| *n > 0);
            if let Some(attempt) = attempt {
                let reason_class =
                    detail.and_then(|detail| detail.get("reasonClass")).and_then(Value::as_str).filter(|s| !s.is_empty()).map_or(Value::Null, |s| json!(s));
                let max = detail.and_then(|detail| detail.get("max")).and_then(Value::as_u64).filter(|n| *n > 0).map_or(Value::Null, |n| json!(n));
                let wait_ms = detail.and_then(|detail| detail.get("waitMs")).and_then(Value::as_u64).map_or(Value::Null, |n| json!(n));
                fields.push(("reasonClass", reason_class));
                fields.push(("attempt", json!(attempt)));
                fields.push(("max", max));
                fields.push(("waitMs", wait_ms));
            } else {
                for key in RETRY_STAGE_KEYS {
                    if spinner.get(key).is_some_and(|held| !held.is_null()) {
                        fields.push((key, Value::Null));
                    }
                }
            }
            return Some(fields);
        }
        "requesting" => "requesting",
        "model_thinking" => "model-thinking",
        "compacting" => "compacting",
        _ => return None,
    };
    if spinner.get("mode").and_then(Value::as_str) == Some(mode) {
        return None;
    }
    let verb = spinner.get("verb").cloned().unwrap_or(Value::Null);
    let mut fields = vec![("mode", json!(mode)), ("verb", verb), ("retryAt", Value::Null), ("retryInMs", Value::Null)];
    if mode == "compacting" {
        fields.push(("compactingStartedAt", json!(now_ms)));
    }
    Some(fields)
}

/// Mode-scoped spinner fields end when the spinner leaves their mode: retry fields belong to `reconnecting`, and
/// `compactingStartedAt` belongs to `compacting`.
pub(crate) fn end_retry(spinner: &mut serde_json::Map<String, Value>) {
    let is_reconnecting = spinner.get("mode").and_then(Value::as_str) == Some("reconnecting");
    let is_compacting = spinner.get("mode").and_then(Value::as_str) == Some("compacting");
    if !is_reconnecting {
        for key in ["retryAt", "retryInMs", "reasonClass", "attempt", "max", "waitMs"] {
            if spinner.get(key).is_some_and(|held| !held.is_null()) {
                spinner.insert(key.to_owned(), Value::Null);
            }
        }
    }
    if !is_compacting && spinner.get("compactingStartedAt").is_some_and(|held| !held.is_null()) {
        spinner.insert("compactingStartedAt".into(), Value::Null);
    }
}

/// `retryInMs` of a reconnecting spinner at `now_ms`, from the deadline the state retains: a client counts the relative wait down
/// from the moment it receives it and never subtracts its own clock from `retryAt`.
pub(crate) fn project_retry(spinner: &mut Value, now_ms: i64) {
    let Some(held) = spinner.as_object_mut() else { return };
    if held.get("mode").and_then(Value::as_str) != Some("reconnecting") {
        return;
    }
    if let Some(retry_at) = held.get("retryAt").and_then(Value::as_i64).filter(|at| *at > 0) {
        held.insert("retryInMs".to_owned(), json!(remaining_ms(retry_at, now_ms)));
    }
}

/// The digits that follow `key` in `body`: where they start and how many.
fn digits_after(body: &[u8], key: &[u8]) -> Option<(usize, usize)> {
    let start = body.windows(key.len()).position(|window| window == key)? + key.len();
    let count = body[start..].iter().take_while(|byte| byte.is_ascii_digit()).count();
    (count > 0).then_some((start, count))
}

/// [`project_retry`] on an encoded frame, without encoding it again: the digits of `"retryInMs":<ms>` of the frame's spinner are
/// replaced with the wait left from its `"retryAt":<ms>`, wherever the two sit among the spinner's keys (the section keeps its
/// own key order, which is not this function's to assume). `None` when the frame holds no retrying spinner (a null deadline has no
/// digits). The copy is the frame's size; it is made only for a snapshot of a thread that is retrying.
pub(crate) fn project_retry_bytes(frame: &[u8], now_ms: i64) -> Option<Vec<u8>> {
    const SPINNER: &[u8] = b"\"spinner\":{";
    let from = frame.windows(SPINNER.len()).position(|window| window == SPINNER)? + SPINNER.len();
    let body = &frame[from..];
    let (deadline_at, deadline_len) = digits_after(body, b"\"retryAt\":")?;
    let retry_at: i64 = std::str::from_utf8(&body[deadline_at..deadline_at + deadline_len]).ok()?.parse().ok()?;
    let (left_at, left_len) = digits_after(body, b"\"retryInMs\":")?;
    let (start, end) = (from + left_at, from + left_at + left_len);
    let mut out = Vec::with_capacity(frame.len());
    out.extend_from_slice(&frame[..start]);
    out.extend_from_slice(remaining_ms(retry_at, now_ms).to_string().as_bytes());
    out.extend_from_slice(&frame[end..]);
    Some(out)
}

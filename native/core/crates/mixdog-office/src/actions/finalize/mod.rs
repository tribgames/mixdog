pub mod commit_stage;
pub mod holds;
pub mod review_stage;
pub mod session_save;

use std::time::Instant;

use mixdog_js::json_number;
use serde_json::{Map, Value};

/// `stepMetrics`: how long each step of a finalize took, in milliseconds to two places, under `<step>Ms`.
#[derive(Clone, Debug, Default)]
pub struct StepMetrics {
    steps: Map<String, Value>,
}

impl StepMetrics {
    /// `timedStep(name, ...)`'s record: `Math.max(0, Number(elapsed.toFixed(2)))`.
    pub fn record(&mut self, name: &str, started: Instant) {
        let elapsed = (started.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0;
        self.steps.insert(format!("{name}Ms"), json_number(elapsed.max(0.0)));
    }

    pub fn to_value(&self) -> Value {
        Value::Object(self.steps.clone())
    }
}

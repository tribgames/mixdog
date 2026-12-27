//! Params of `ui/relayPayloadRefused`: the relay refused an oversize frame of this core's leg (Node's `relay-payload-refused` desktop event).

use serde::Deserialize;
use serde::Serialize;

/// The size of the refused frame and the relay's ceiling, each null when the relay reported none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
pub struct UiRelayPayloadRefusedParams {
    #[cfg_attr(feature = "codegen", ts(type = "number | null"))]
    pub bytes: Option<u64>,
    #[cfg_attr(feature = "codegen", ts(type = "number | null"))]
    pub limit: Option<u64>,
}

//! Params of the host notification methods that the core sends to the desktop beside `host/notification/show`.

use serde::Deserialize;
use serde::Serialize;

/// `host/notification/close`: closes the notification of one approval or question (`waitId`) that was answered or withdrawn, or
/// without one every toast still showing for a server's connection (its notifier ended), so a toast cannot be clicked after what
/// it is about is gone.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct HostNotificationCloseParams {
    /// The server connection the notification is for; none for this PC's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_id: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_close_params_keep_their_wire_name() {
        for wire in [r#"{"connectionId":"srv"}"#, r#"{"waitId":"a1"}"#] {
            let params: HostNotificationCloseParams = serde_json::from_str(wire).expect("params");
            assert_eq!(serde_json::to_string(&params).expect("json"), wire);
        }
    }
}

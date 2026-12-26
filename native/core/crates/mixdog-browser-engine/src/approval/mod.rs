//! The approval module of the browser engine. Submodules are filled by the tasks named on their first line.

use std::sync::LazyLock;

use serde::Deserialize;

pub mod binding;
pub mod classify;
pub mod inspect;
pub mod payment;
pub mod requester;

/// Canonical shared approval rules loaded from `assets/page/approval-rules.json` (shared with desktop TS).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRules {
    /// Words that publish or answer in public: a native form submit named so is a post too.
    pub post_control_name: String,
    /// Words that submit or send.
    pub send_control_name: String,
    pub commit_control_label: String,
    pub card_page_pay_label: String,
    pub checkout_entry_label: String,
    pub sensitive_field_name: String,
    pub card_number_value: String,
    pub selector_value_attr: String,
    pub low_risk_step_actions: Vec<String>,
    pub payment_processor_frame_hosts: Vec<String>,
}

static APPROVAL_RULES: LazyLock<ApprovalRules> =
    LazyLock::new(|| serde_json::from_str(include_str!("../../assets/page/approval-rules.json")).expect("valid approval-rules.json"));

pub fn approval_rules() -> &'static ApprovalRules {
    &APPROVAL_RULES
}

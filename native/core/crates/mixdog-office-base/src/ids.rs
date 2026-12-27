//! The ids of Office sessions and transactions: a prefix and 16 hex digits of a random UUID.

use uuid::Uuid;

fn sixteen_hex() -> String {
    Uuid::new_v4().simple().to_string()[..16].to_owned()
}

/// `officeSessionId()`: `office_` and 16 hex digits.
pub fn office_session_id() -> String {
    format!("office_{}", sixteen_hex())
}

/// The id of a transaction (`office-transactions.mjs`): `office_tx_` and 16 hex digits.
pub fn office_transaction_id() -> String {
    format!("office_tx_{}", sixteen_hex())
}

//! The leaked tool-call guard and the decoders that wire it, replayed from Node's recorded behaviour
//! (`golden/leaked_toolcall.json`).

use super::leak::Dedupe;

/// A repeated native id is one call; a name+arguments repeat of a minted id is one call; a native call a leak
/// already ran is suppressed once.
#[test]
fn the_dedupe_follows_node_s_identity_rules() {
    let args = serde_json::json!({ "path": "a.txt" });
    let mut dedupe = Dedupe::default();
    assert!(dedupe.should_dispatch("read", &args, "call_leaked_0123456789abcdef"));
    assert!(!dedupe.should_dispatch("read", &args, ""));
    assert!(!dedupe.should_dispatch("read", &args, "call_native"), "the native copy of a leak that ran");
    assert!(dedupe.should_dispatch("read", &args, "call_other"), "a second native call is its own");
    assert!(!dedupe.should_dispatch("read", &args, "call_other"));
}

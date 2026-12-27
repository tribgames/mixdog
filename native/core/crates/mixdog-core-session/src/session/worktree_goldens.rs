//! The refusal and transition texts a person reads, on real git repositories: each scenario runs its steps and asserts the
//! {code, message, details} (or result fields) byte for byte. Machine paths are the placeholders <REPO>, <WT> and <DATA>, with / separators.

use serde_json::Value;

use super::worktree_tests::Rig;
use super::worktree_tests::rig;
use super::*;

fn expected(text: &str) -> Value {
    serde_json::from_str(text).expect("the expected text parses")
}

const INPUT_VALIDATION: &str = r##"{"invalid_name":{"error":{"code":null,"message":"worktree name is invalid: use letters, digits, \".\", \"_\" or \"-\", starting with a letter or digit","details":null}},"bad_carry":{"error":{"code":null,"message":"carryChanges must be one of leave, carry.","details":null}},"empty_branch":{"error":{"code":null,"message":"workspace target branch must be a non-empty string.","details":null}},"bad_branch":{"error":{"code":null,"message":"Invalid branch name.","details":null}}}"##;

fn scrub(value: &mut Value, roots: &[(String, &'static str)]) {
    match value {
        Value::String(text) => {
            let mut out = text.replace('\\', "/");
            for (root, label) in roots {
                out = out.replace(root.as_str(), label);
            }
            *text = out;
        }
        Value::Array(items) => items.iter_mut().for_each(|item| scrub(item, roots)),
        Value::Object(map) => map.values_mut().for_each(|item| scrub(item, roots)),
        _ => {}
    }
}

fn slashes(path: impl AsRef<std::path::Path>) -> String {
    path.as_ref().to_string_lossy().replace('\\', "/")
}

/// Paths as the expected texts spell them: the worktree first (it lives under the data dir).
fn roots(rig: &Rig, worktree: Option<&str>) -> Vec<(String, &'static str)> {
    let mut roots = Vec::new();
    if let Some(worktree) = worktree {
        roots.push((slashes(worktree), "<WT>"));
    }
    roots.push((slashes(&rig.repo), "<REPO>"));
    roots.push((slashes(&rig.data), "<DATA>"));
    roots
}

fn recorded(rig: &Rig, worktree: Option<&str>, mut value: Value) -> Value {
    scrub(&mut value, &roots(rig, worktree));
    value
}

/// `{error: {code, message, details}}`, as a refused call answers.
fn error_value(failure: &ScmFailure) -> Value {
    let details = match failure.detail().map(serde_json::to_value) {
        Some(Ok(Value::Object(mut fields))) => {
            fields.remove("type");
            if fields.is_empty() { Value::Null } else { Value::Object(fields) }
        }
        _ => Value::Null,
    };
    json!({ "error": { "code": failure.code(), "message": thrown_message(failure), "details": details } })
}

fn thrown(result: Result<Value, ScmFailure>) -> Value {
    match result {
        Ok(value) => panic!("expected a refusal, got {value}"),
        Err(failure) => error_value(&failure),
    }
}

#[tokio::test]
async fn input_validation_texts_are_what_the_user_reads() {
    let rig = rig();
    let cancel = CancellationToken::new();
    let request = |name: &str, carry: Option<&str>, tx: &str| RequestWorktree {
        name: Some(name.into()),
        provision: true,
        carry_changes: carry.map(str::to_owned),
        tx_id: tx.into(),
        ..RequestWorktree::default()
    };
    let select = |branch: &str, create: bool, tx: &str| SelectBranch { branch: branch.into(), create, tx_id: tx.into(), ..SelectBranch::default() };
    let actual = json!({
        "invalid_name": thrown(rig.ws.request_worktree("lead", request("Bad Name!", None, "v1"), false, &cancel).await),
        "bad_carry": thrown(rig.ws.request_worktree("lead", request("ok", Some("bogus"), "v2"), false, &cancel).await),
        "empty_branch": thrown(rig.ws.select_branch("lead", select("", false, "v3"), false, &cancel).await),
        "bad_branch": thrown(rig.ws.select_branch("lead", select("a..b", true, "v4"), false, &cancel).await),
    });
    assert_eq!(recorded(&rig, None, actual), expected(INPUT_VALIDATION), "input_validation");
}

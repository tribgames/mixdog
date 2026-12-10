//! The slow-tool trace settings.

use mixdog_trace as t;

#[test]
fn slow_tool_settings_follow_the_environment() {
    let get = |pairs: &'static [(&'static str, &'static str)]| move |name: &str| pairs.iter().find(|(k, _)| *k == name).map(|(_, v)| (*v).to_string());
    let default = t::SlowTool::from_env(&get(&[]));
    assert_eq!(default.threshold_ms, 3000);
    assert_eq!(default.names, Some(vec!["recall".into(), "grep".into(), "code_graph".into()]));
    let all = t::SlowTool::from_env(&get(&[("MIXDOG_SLOW_TOOL_TRACE_MS", "10x"), ("MIXDOG_SLOW_TOOL_TRACE_NAMES", " * ")]));
    assert_eq!((all.threshold_ms, all.names), (10, None));
    let bad = t::SlowTool::from_env(&get(&[("MIXDOG_SLOW_TOOL_TRACE_MS", "-5")]));
    assert_eq!(bad.threshold_ms, 3000);
}

#[test]
fn single_file_grep_rows_cover_their_lines_in_either_form() {
    let args = serde_json::json!({ "path": "src/a.rs" });
    let covered = |text: &str| t::parse_grep_coverage(&serde_json::Value::from(text), "grep", Some(&args), None);
    let expected = Some(serde_json::json!([{ "path": "src/a.rs", "line": 3 }, { "path": "src/a.rs", "line": 9 }]));
    assert_eq!(covered("3\tlet a = 1;\n9\tlet b = 2;"), expected);
    assert_eq!(covered("3:let a = 1;\n9:let b = 2;"), expected, "a result stored before numbered rows");
}

/// Defect caught: grouped rows counted for the searched directory, and a row whose text held `x:7:y` for a file `3\tsee x`.
#[test]
fn grouped_grep_rows_cover_lines_of_the_file_above_them() {
    let args = serde_json::json!({ "path": "src" });
    let text = "src/a.rs (2 hits)\n3\tsee b:7:c\n9\tx\nsrc/b.rs\n4\ty";
    assert_eq!(
        t::parse_grep_coverage(&serde_json::Value::from(text), "grep", Some(&args), None),
        Some(serde_json::json!([{ "path": "src/a.rs", "line": 3 }, { "path": "src/a.rs", "line": 9 }, { "path": "src/b.rs", "line": 4 }]))
    );
}

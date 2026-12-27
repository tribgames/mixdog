use super::*;
#[test]
fn deeply_nested_classes_report_a_stack_overflow_instead_of_crashing() {
    let deep = format!("{}{}", "[".repeat(50_000), "]".repeat(50_000));
    assert_eq!(js_regex_error(&deep, "v").map(|m| m.rsplit(": ").next().unwrap_or("").to_owned()).as_deref(), Some("Maximum call stack size exceeded"));
    assert_eq!(js_regex_error(&format!("{}{}", "[".repeat(100), "]".repeat(100)), "v"), None);
}

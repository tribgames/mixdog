//! The issue records every inspection builds (`Office-Issue`, `Add-CappedOfficeIssue`, `Missing-FontIssue` of
//! `office-com-host.ps1`): the three readers (Word, Excel, PowerPoint) all call them.

use crate::platform::FontSet;
use crate::ps::ObjectKind;
use crate::ps::Value;

/// How many issues a capped inspection keeps before it counts what it leaves out.
pub const ISSUE_CAP: usize = 500;

/// `Office-Issue`: `{ severity, code, path, message }`.
pub fn office_issue(severity: &str, code: &str, path: &str, message: &str) -> Value {
    Value::object(
        ObjectKind::Ordered,
        vec![("severity", Value::string(severity)), ("code", Value::string(code)), ("path", Value::string(path)), ("message", Value::string(message))],
    )
}

/// `Add-CappedOfficeIssue`: the issue is kept while fewer than `limit` are held, else it is counted in `omitted`.
pub fn add_capped_office_issue(issues: &mut Vec<Value>, omitted: &mut i32, issue: Value, limit: usize) {
    if issues.len() < limit {
        issues.push(issue);
    } else {
        *omitted += 1;
    }
}

/// `Missing-FontIssue`: a warning for a font name the machine does not have; a blank name, a theme font (`+mn-lt`) and an
/// installed one give none.
pub fn missing_font_issue(fonts: &FontSet, name: &str, path: &str) -> Option<Value> {
    if name.trim().is_empty() || name.starts_with('+') || fonts.contains(name) {
        return None;
    }
    Some(office_issue("warning", "missing_font", path, &format!("Font is not installed: {name}")))
}

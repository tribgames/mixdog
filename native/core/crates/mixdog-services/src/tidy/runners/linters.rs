//! The JSON-reporting linters: ESLint and ShellCheck. Both exit 1 for "found something" and
//! higher when they could not lint what they were given.

use std::path::Path;

use async_trait::async_trait;
use serde_json::Value;

use super::shared::*;
use crate::tidy::process::ProcessResult;

fn rows(stdout: &str) -> Option<Vec<Value>> {
    serde_json::from_str(mixdog_js::js_trim(stdout)).ok()
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

fn linted(r: &ProcessResult) -> bool {
    r.code == 0 || r.code == 1
}

// ---- ESLint: project-local only, JSON formatter; `--fix` applies its own fixes.

/// The start of the warning ESLint gives, with no rule, for a file its configuration ignores.
const IGNORED: &str = "File ignored";

/// The files of an ESLint JSON report; `None` when the output is not that document.
pub fn parse_eslint_json(stdout: &str, cwd: &Path) -> Option<Findings> {
    let mut found = Findings::default();
    for row in rows(stdout)? {
        let file = to_rel(cwd, text(&row, "filePath"));
        if number(row.get("fixableErrorCount")) + number(row.get("fixableWarningCount")) > 0 {
            found.changed.push(file.clone());
        }
        for m in row.get("messages").and_then(Value::as_array).into_iter().flatten() {
            let rule = m.get("ruleId").and_then(Value::as_str).filter(|r| !r.is_empty());
            if rule.is_none() && text(m, "message").starts_with(IGNORED) {
                found.ignored.push(file.clone());
                continue;
            }
            found.diagnostics.push(diagnostic(DiagnosticInit {
                file: &file,
                line: number(m.get("line")),
                col: number(m.get("column")),
                code: rule.unwrap_or("eslint"),
                message: text(m, "message"),
                severity: if number(m.get("severity")) == 2 { "error" } else { "warning" },
                fixable: m.get("fix").is_some_and(|f| !f.is_null()),
            }));
        }
    }
    found.changed = unique_paths(found.changed);
    Some(found)
}

pub struct Eslint;

#[async_trait]
impl Runner for Eslint {
    fn id(&self) -> &'static str {
        "eslint"
    }
    async fn check(&self, req: &RunRequest) -> RunnerResult {
        let read = |r: &ProcessResult, _: &[String]| match parse_eslint_json(&r.stdout, &req.cwd) {
            Some(found) if linted(r) => Batch::Done(found),
            _ => Batch::Incomplete(said(r)),
        };
        run_batches(req, "eslint", &req.files, req.files_per_spawn, &|files| Invocation::over(req, &["-f", "json"], files), &read).await.into_result()
    }
    async fn fix(&self, req: &RunRequest) -> RunnerResult {
        run_writes(req, "eslint", &["--fix"], &linted).await.into_result()
    }
}

// ---- ShellCheck: JSON reporter, lint only.

/// The rows of `shellcheck -f json`; `None` when the output is not that document.
pub fn parse_shellcheck_json(stdout: &str, cwd: &Path) -> Option<Vec<Diagnostic>> {
    Some(
        rows(stdout)?
            .iter()
            .map(|row| {
                let code = match row.get("code") {
                    Some(c) if !c.is_null() && *c != 0 && *c != "" => format!("SC{}", c.as_str().map_or_else(|| c.to_string(), str::to_owned)),
                    _ => "shellcheck".to_owned(),
                };
                diagnostic(DiagnosticInit {
                    file: &to_rel(cwd, text(row, "file")),
                    line: number(row.get("line")),
                    col: number(row.get("column")),
                    code: &code,
                    message: text(row, "message"),
                    severity: level_severity(text(row, "level")),
                    fixable: false,
                })
            })
            .collect(),
    )
}

pub struct Shellcheck;

#[async_trait]
impl Runner for Shellcheck {
    fn id(&self) -> &'static str {
        "shellcheck"
    }
    async fn check(&self, req: &RunRequest) -> RunnerResult {
        let read = |r: &ProcessResult, _: &[String]| match parse_shellcheck_json(&r.stdout, &req.cwd) {
            Some(diagnostics) if linted(r) => Batch::Done(Findings { diagnostics, ..Default::default() }),
            _ => Batch::Incomplete(said(r)),
        };
        run_batches(req, "shellcheck", &req.files, req.files_per_spawn, &|files| Invocation::over(req, &["-f", "json"], files), &read).await.into_result()
    }
    /// ShellCheck writes nothing: no finding of its is fixable, so no file reaches a fix.
    async fn fix(&self, _: &RunRequest) -> RunnerResult {
        RunnerResult::default()
    }
}

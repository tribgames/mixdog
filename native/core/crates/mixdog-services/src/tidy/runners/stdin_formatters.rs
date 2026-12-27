//! The formatters run one file at a time through stdin (see `stdin`): google-java-format, ktfmt
//! and `zig fmt`. Each reads the text, prints it formatted, and exits non-zero for text it cannot
//! parse.

use async_trait::async_trait;

use super::shared::*;
use super::stdin::{LineEndings, format_each};

/// A formatter whose call needs nothing read from the project.
pub struct StdinFormatter {
    pub id: &'static str,
    /// The arguments for the file at an index of the request's files.
    pub call: fn(&RunRequest, usize) -> Vec<String>,
}

#[async_trait]
impl Runner for StdinFormatter {
    fn id(&self) -> &'static str {
        self.id
    }
    async fn check(&self, req: &RunRequest) -> RunnerResult {
        format_each(req, self.id, false, LineEndings::Source, &|index| Ok((self.call)(req, index))).await
    }
    async fn fix(&self, req: &RunRequest) -> RunnerResult {
        format_each(req, self.id, true, LineEndings::Source, &|index| Ok((self.call)(req, index))).await
    }
}

/// The style tidy asks an engine for where the engine has no configuration file to say it:
/// `flags`, unless the project's own command for the engine gives arguments.
fn style(req: &RunRequest, flags: &[&str]) -> Vec<String> {
    if req.args.is_empty() { flags.iter().map(|flag| (*flag).to_owned()).collect() } else { Vec::new() }
}

/// google-java-format: `-` formats stdin. It reads no configuration; left to itself it indents
/// by two (Google style), so tidy asks for AOSP style, the four spaces most Java is written in.
pub fn google_java_format(req: &RunRequest, _: usize) -> Vec<String> {
    [style(req, &["--aosp"]), vec!["-".to_owned()]].concat()
}

/// ktfmt: `-` formats stdin, named by the file's path from where ktfmt runs: its errors carry
/// that name, and it reads the `.editorconfig` files from that path upward. Left to itself it
/// indents by two and reads no `.editorconfig`; tidy asks for the Kotlin coding conventions and
/// for the project's `.editorconfig` to be honoured.
pub fn ktfmt(req: &RunRequest, index: usize) -> Vec<String> {
    [style(req, &["--kotlinlang-style", "--enable-editorconfig"]), vec![format!("--stdin-name={}", req.files[index]), "-".to_owned()]].concat()
}

/// `zig fmt --stdin`. It has no configuration.
pub fn zig(_: &RunRequest, _: usize) -> Vec<String> {
    vec!["--stdin".to_owned()]
}

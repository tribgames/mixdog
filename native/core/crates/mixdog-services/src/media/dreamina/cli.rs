//! The `dreamina-canvas` process: how it is run and installed, the reply envelope it prints, and the redaction its
//! output passes before anything reaches the renderer or log.

use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::{CLI_NAME, MAX_ERROR_CHARS, NOT_INSTALLED, TRANSFER_TIMEOUT, UPDATE_COMMANDS, bound_message, on_disk};
use crate::tidy::process::{Processes, RunOptions};

/// One CLI call: the JSON envelope it printed (`{ ok, data | error, … }`) and how it ended.
#[derive(Debug, Clone, Default)]
pub struct CliReply {
    pub exit: i32,
    pub timed_out: bool,
    pub body: Value,
    /// What the CLI printed when it gave no envelope (a failed start included).
    pub output: String,
}

const REDACTED: &str = "[REDACTED]";

static DREAMINA_JSON_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)"((?:credit_?confirmation_?|delete_?confirmation_?|session_?|auth_?|device_?|user_?|csrf_?)?(?:token|code|secret|cookie|session(?:_?id)?|authorization|verification_?uri(?:_?complete)?))"\s*:\s*"(?:[^"\\]|\\.)*""#)
        .expect("constant pattern")
});
static DREAMINA_CLI_FLAG_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(--?(?:credit-token|delete-token|device-code|user-code|session-id|session|token|cookie|auth|secret|api-key)(?:=|\s+))[^\s"'&;]+"#)
        .expect("constant pattern")
});
static DREAMINA_LABEL_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b((?:device|user|verification|confirmation|session|auth)[ _-]?(?:code|token|id)\s*[:=]\s*)[^\s"',;}\]]+"#).expect("constant pattern")
});
static DREAMINA_QUERY_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)([?&](?:code|user_?code|device_?code|token|access_?token|refresh_?token|id_?token|session|session_?id|sid|ticket|auth|sig|signature|key|secret|state|credential)=)[^&\s"'<>#]+"#)
        .expect("constant pattern")
});
static DREAMINA_HEADER_SECRET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?im)^((?:authorization|cookie|set-cookie|x-api-key|x-auth-token)\s*:\s*).+$"#).expect("constant pattern"));
static DREAMINA_URL_USERINFO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)(https?://)[^\s/@]+:[^\s/@]+@"#).expect("constant pattern"));
static DREAMINA_SESSION_URL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)(https?://[^/\s"'<>]+)/(?:auth|login|oauth|device|session|callback)(?:/|\?|#)[^\s"'<>]*"#).expect("constant pattern"));

/// Scrubs OAuth tokens, confirmation/device codes, cookies, auth headers, and session URLs before
/// CLI output or diagnostics reach the renderer or log.
pub(in crate::media) fn redact_cli_text(text: &str) -> String {
    let scrubbed = mixdog_ai::oauth::scrub::scrub_oauth_secrets(text, &[]);
    let scrubbed = DREAMINA_JSON_SECRET.replace_all(&scrubbed, |caps: &regex::Captures<'_>| format!("\"{}\":\"{REDACTED}\"", &caps[1]));
    let scrubbed = DREAMINA_CLI_FLAG_SECRET.replace_all(&scrubbed, format!("${{1}}{REDACTED}").as_str());
    let scrubbed = DREAMINA_LABEL_SECRET.replace_all(&scrubbed, format!("${{1}}{REDACTED}").as_str());
    let scrubbed = DREAMINA_QUERY_SECRET.replace_all(&scrubbed, format!("${{1}}{REDACTED}").as_str());
    let scrubbed = DREAMINA_HEADER_SECRET.replace_all(&scrubbed, format!("${{1}}{REDACTED}").as_str());
    let scrubbed = DREAMINA_URL_USERINFO.replace_all(&scrubbed, format!("${{1}}{REDACTED}@").as_str());
    DREAMINA_SESSION_URL.replace_all(&scrubbed, format!("${{1}}/{REDACTED}").as_str()).into_owned()
}

impl CliReply {
    pub fn ok(&self) -> bool {
        self.body.get("ok") == Some(&Value::Bool(true))
    }

    pub fn data(&self) -> &Value {
        &self.body["data"]
    }

    pub(super) fn code(&self) -> Option<i64> {
        self.body.pointer("/error/code").and_then(Value::as_i64)
    }

    /// The error's summary and its verified causes, or what the CLI printed, redacted and bounded. Each part
    /// is redacted before they are joined and capped, so a cause that opens with a header line is still scrubbed
    /// as one and no secret is cut in half before redaction.
    pub fn error_text(&self) -> String {
        let text = if let Some(error) = self.body.get("error") {
            let causes = error["diagnostics"].as_array().into_iter().flatten().filter_map(|cause| cause["detail"].as_str());
            let parts: Vec<String> =
                std::iter::once(error["message"].as_str().unwrap_or_default()).chain(causes).filter(|part| !part.is_empty()).map(redact_cli_text).collect();
            parts.join(" ")
        } else if self.output.is_empty() {
            format!("{CLI_NAME} gave no answer (exit {}).", self.exit)
        } else {
            redact_cli_text(&self.output)
        };
        mixdog_js::slice_utf16(&text, MAX_ERROR_CHARS)
    }
}

/// The `dreamina-canvas` process, behind a seam tests replace.
#[async_trait]
pub trait DreaminaCli: Send + Sync {
    async fn installed(&self) -> bool;
    /// `dreamina-canvas --format json --non-interactive <args>`; `cancel` ends it early.
    async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply;
    /// Runs the known official Dreamina installer command for this platform.
    async fn install(&self, terminal: &str, command: &str) -> Result<(), String>;
}

/// The update the CLI recommends on any reply (`meta.updateRecommendation`).
pub(super) fn recommendation(reply: &CliReply) -> Option<&Value> {
    reply.body.pointer("/meta/updateRecommendation").filter(|value| value.is_object())
}

/// The installed CLI, run under the shared process manager.
pub struct ProcessCli {
    processes: Processes,
    /// `~/bin`, where the CLI's installer puts it: read when this process's PATH does not reach it.
    home_bin: Option<PathBuf>,
    cwd: PathBuf,
}

impl ProcessCli {
    pub fn new(processes: Processes, home: Option<PathBuf>, cwd: PathBuf) -> Self {
        Self { processes, home_bin: home.map(|home| home.join("bin")), cwd }
    }

    async fn locate(&self) -> Option<PathBuf> {
        if let Some(found) = self.processes.which(CLI_NAME, None).await {
            return Some(found);
        }
        let candidate = self.home_bin.as_ref()?.join(if cfg!(windows) { "dreamina-canvas.exe" } else { CLI_NAME });
        let probe = candidate.clone();
        on_disk(self.processes.durability(), move |lane| mixdog_fsio::exists(lane, &probe)).await.unwrap_or(false).then_some(candidate)
    }
}

/// The last printed line that is a reply envelope.
fn envelope(text: &str) -> Option<Value> {
    text.lines()
        .rev()
        .map(str::trim)
        .filter(|line| line.starts_with('{'))
        .find_map(|line| serde_json::from_str::<Value>(line).ok().filter(|value| value.get("ok").is_some()))
}

fn first_output(error: &str, stderr: &str, stdout: &str) -> String {
    [error, stderr.trim(), stdout.trim()]
        .into_iter()
        .find(|text| !text.is_empty())
        .map(|text| mixdog_js::slice_utf16(&redact_cli_text(text), MAX_ERROR_CHARS))
        .unwrap_or_default()
}

pub(in crate::media) fn format_install_error(code: i32, error: &str, stderr: &str, stdout: &str) -> String {
    bound_message(format!("The Dreamina CLI installer did not finish (exit {code}): {}", first_output(error, stderr, stdout)))
}

#[async_trait]
impl DreaminaCli for ProcessCli {
    async fn installed(&self) -> bool {
        self.locate().await.is_some()
    }

    async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
        let Some(bin) = self.locate().await else {
            return CliReply { exit: -1, output: NOT_INSTALLED.to_owned(), ..CliReply::default() };
        };
        let mut argv = vec!["--format".to_owned(), "json".to_owned(), "--non-interactive".to_owned()];
        argv.extend(args);
        let mut options = RunOptions::new(&self.cwd);
        options.timeout = timeout;
        options.cancel = cancel.as_ref();
        let result = self.processes.run(&bin.to_string_lossy(), &argv, options).await;
        let body = envelope(&result.stdout).or_else(|| envelope(&result.stderr)).unwrap_or(Value::Null);
        let output = if body.is_null() { first_output(&result.error, &result.stderr, &result.stdout) } else { String::new() };
        CliReply { exit: result.code, timed_out: result.timed_out, body, output }
    }

    async fn install(&self, terminal: &str, command: &str) -> Result<(), String> {
        if !UPDATE_COMMANDS.contains(&(terminal, command)) {
            return Err("Refused to run an unrecognized Dreamina update command.".to_owned());
        }
        let (program, args) =
            if cfg!(windows) { ("powershell", vec!["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", command]) } else { ("bash", vec!["-c", command]) };
        let args: Vec<String> = args.into_iter().map(str::to_owned).collect();
        let mut options = RunOptions::new(&self.cwd);
        options.timeout = TRANSFER_TIMEOUT;
        let result = self.processes.run(program, &args, options).await;
        if result.code == 0 && !result.timed_out {
            return Ok(());
        }
        Err(format_install_error(result.code, &result.error, &result.stderr, &result.stdout))
    }
}

/// Permit budget for a shared/exclusive semaphore gate: callers take one permit, exclusive holders take all.
pub(super) const GATE_PERMITS: u32 = 1 << 20;

/// The CLI as this core uses it: every call and install holds it shared, the automatic update alone; letting go of it,
/// or of a run, wakes an update waiting for its turn.
pub(super) struct SharedCli {
    pub(super) inner: Arc<dyn DreaminaCli>,
    pub(super) uses: tokio::sync::Semaphore,
    pub(super) released: tokio::sync::Notify,
}

impl SharedCli {
    pub(super) async fn installed(&self) -> bool {
        self.inner.installed().await
    }

    pub(super) async fn run(&self, args: Vec<String>, timeout: Duration, cancel: Option<CancellationToken>) -> CliReply {
        let _using = Released::new(self.uses.acquire().await.expect("dreamina cli gate never closes"), &self.released);
        self.inner.run(args, timeout, cancel).await
    }

    pub(super) async fn install(&self, terminal: &str, command: &str) -> Result<(), String> {
        let _using = Released::new(self.uses.acquire().await.expect("dreamina cli gate never closes"), &self.released);
        self.inner.install(terminal, command).await
    }
}

/// A hold that wakes a waiting CLI update once it is let go.
pub(super) struct Released<'a, G> {
    guard: Option<G>,
    wake: &'a tokio::sync::Notify,
}

impl<'a, G> Released<'a, G> {
    pub(super) fn new(guard: G, wake: &'a tokio::sync::Notify) -> Self {
        Self { guard: Some(guard), wake }
    }
}

impl<G> Drop for Released<'_, G> {
    fn drop(&mut self) {
        drop(self.guard.take());
        self.wake.notify_one();
    }
}
